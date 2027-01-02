//! Reconstruct immutable domain facts from the normalized SQLite schema.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};

use rusqlite::{params, Connection, OptionalExtension, Row};
use serde::de::DeserializeOwned;
use thala_domain::agent::{availability_inputs, DiscoveryRecord, HarnessKind};
use thala_domain::authorization::{AgentModel, Authorization};
use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, LedgerEntry, LedgerEntryRef, Units};
use thala_domain::candidate::{
    AcceptanceRecord, Candidate, CandidateIdentity, CandidateRefRecord, Lineage, Surface,
};
use thala_domain::claim::Claim;
#[cfg(test)]
use thala_domain::closure::Closure;
use thala_domain::decision::{Decision, DecisionKind};
use thala_domain::digest::Digest;
use thala_domain::evidence::{
    Evidence, EvidenceProducer, EvidenceSubject, EvidenceVerdict, FreshnessRule, Provenance,
};
use thala_domain::facts::{ChildClaimFact, ClaimFacts};
use thala_domain::gate::{Gate, GateIdentity, GateRecord};
use thala_domain::git_operation::{
    ExpectedResult, GitOperation, GitOperationKind, GitOperationResult, MergeReceipt,
};
use thala_domain::ids::{
    AcceptanceCriterionId, BranchName, BudgetId, CandidateId, ClaimId, CommitId, DecisionId,
    EvidenceId, JobId, JudgmentId, OperationId, PlanId, RepoId, ReservationId, Seq,
    ShipCandidateId, SnapshotId, SpecId, SpecVersionRef, StageId, TreeId, WorkDiffId, WorktreeId,
};
use thala_domain::job::{
    InputManifest, Job, JobOutcome, JobRef, JobResult, JobState, LaunchRefusal, RuntimeEnvelope,
    RuntimeInstanceRecord, RuntimeInstanceSource, Shell, SlotUsage,
};
use thala_domain::judgment::{
    AskReason, Judgment, JudgmentOutcome, JudgmentReply, JudgmentRequest, QualificationKey,
};
use thala_domain::persona::Persona;
use thala_domain::plan::Plan;
use thala_domain::projection::{
    AgentStatusView, ClaimStatusView, ClosureCursorView, ClosureView, DerivedViewRecord,
    DoctorEntry, DoctorKind, DoctorView, MonitorCursor, MonitorError, NotificationKind,
    NotificationRecord, RuntimeStatusView, SkillStatusView,
};
use thala_domain::resource::{decide_availability, AvailabilityDecision};
use thala_domain::resource::{
    merge_quota_windows, ResourceFacts, SubscriptionAvailability, SubscriptionReservationRecord,
};
use thala_domain::ship_candidate::{ConflictInfo, MergeStrategy, ShipCandidate, TargetTip};
use thala_domain::skill::{SkillListSnapshot, SkillValidation};
use thala_domain::snapshot::{Snapshot, SnapshotBody, SnapshotKind};
use thala_domain::spec::Spec;
use thala_domain::workflow::{Workflow, WorkflowIdentity};
use thala_domain::worktree::{WorktreeEvent, WorktreeIntent, WorktreeRecord};

use crate::connection::StoreError;

mod daily;
pub(crate) mod gate_scope;
pub use daily::*;
mod experience;
pub use experience::*;
pub(crate) mod m5;
pub use m5::*;
mod performance;
pub use performance::*;
mod runtime_snapshots;
use runtime_snapshots::{load_runtime_discoveries, load_runtime_quotas};
pub(crate) use runtime_snapshots::{register_reader, RuntimeSnapshotFacts};
mod scheduling;
pub use scheduling::*;
mod workflow_stats;
pub use workflow_stats::*;

type RuntimeQuotas = BTreeMap<(String, AgentModel), SubscriptionAvailability>;

fn decode<T: DeserializeOwned>(source: &str) -> Result<T, StoreError> {
    Ok(serde_json::from_str(source)?)
}

// 沿用 SQL 欄位原有的引號與 JSON 跳脫規則。常見列舉值和 64 字元摘要不用配置暫存字串。
pub(crate) fn decode_quoted<T: DeserializeOwned>(source: &str) -> Result<T, StoreError> {
    if source.len() > 64 {
        return decode(&format!("\"{source}\""));
    }
    let mut bytes = [b'"'; 66];
    bytes[1..1 + source.len()].copy_from_slice(source.as_bytes());
    decode(std::str::from_utf8(&bytes[..source.len() + 2]).expect("在 UTF-8 兩側加引號"))
}

fn digest(source: &str) -> Result<Digest, StoreError> {
    // 非標準的字串仍交給原來的 JSON 解碼器，保留跳脫字元與錯誤位置。
    Digest::from_lower_hex(source).map_or_else(|| decode_quoted(source), Ok)
}

fn seq(value: i64) -> Result<Seq, StoreError> {
    u64::try_from(value)
        .map(Seq)
        .map_err(|_| StoreError::InvalidData(format!("SQLite 序號為負值：{value}")))
}

// reject 在資料庫只存內容。把解碼後的值移入外層物件，保留重複欄位取最後一筆的規則。
fn tagged_reject(source: &str) -> Result<serde_json::Value, StoreError> {
    let mut fields = serde_json::Map::new();
    fields.insert("reject".into(), decode(source)?);
    Ok(serde_json::Value::Object(fields))
}

// SQL 的 reject 列已確定種類。只為這個變體產生 Value 解碼，避免把其餘
// DecisionKind 和相依資料的解碼器也各編譯一份。仍用外部標記保留型別錯誤。
fn reject_decision(value: serde_json::Value) -> serde_json::Result<DecisionKind> {
    #[derive(serde::Deserialize)]
    #[serde(
        rename_all = "snake_case",
        expecting = "struct variant DecisionKind::Reject"
    )]
    enum Content {
        Reject {
            reason: thala_domain::ids::NonEmptyString,
            #[serde(default)]
            resolution: Option<CandidateId>,
        },
    }
    let Content::Reject { reason, resolution } = serde_json::from_value(value)?;
    Ok(match resolution {
        Some(resolution) => DecisionKind::ConflictResolutionRejected { resolution, reason },
        None => DecisionKind::Reject { reason },
    })
}

fn decode_reject<T: DeserializeOwned>(
    source: &str,
    from_value: impl FnOnce(serde_json::Value) -> serde_json::Result<T>,
) -> Result<T, StoreError> {
    let mut tagged = tagged_reject(source)?;
    // 一般紀錄只有字串欄位。非標準結構和錯誤仍經過原有的文字解碼，
    // 保留巢狀上限、型別檢查和錯誤位置。
    if tagged["reject"]
        .as_object()
        .is_some_and(|fields| fields.values().all(serde_json::Value::is_string))
    {
        if let Ok(value) = from_value(tagged) {
            return Ok(value);
        }
        tagged = tagged_reject(source)?;
    }
    decode(&tagged.to_string())
}

fn workflow_identity_text(identity: &WorkflowIdentity) -> Result<String, StoreError> {
    Ok(serde_json::from_value(serde_json::to_value(identity)?)?)
}

const SELECT_CLAIM: &str =
    "SELECT claim_id, issue_ref, root_claim_id, parent_claim_id, repo, target_branch,
            spec_id, spec_version, authorization_version, workflow_identity, closure_kind, closure_json
     FROM claims";

fn load_claim_row(connection: &Connection, claim_id: &ClaimId) -> Result<Claim, StoreError> {
    let mut statement =
        connection.prepare_cached(&format!("{SELECT_CLAIM} WHERE claim_id = ?1"))?;
    let mut rows = statement.query([claim_id.as_ref()])?;
    claim_from_row(rows.next()?.ok_or(rusqlite::Error::QueryReturnedNoRows)?)
}

fn claim_from_row(row: &Row<'_>) -> Result<Claim, StoreError> {
    let row = (
        row.get::<_, String>(0)?,
        row.get::<_, Option<String>>(1)?,
        row.get::<_, String>(2)?,
        row.get::<_, Option<String>>(3)?,
        row.get::<_, String>(4)?,
        row.get::<_, String>(5)?,
        row.get::<_, String>(6)?,
        row.get::<_, u32>(7)?,
        row.get::<_, u32>(8)?,
        row.get::<_, String>(9)?,
        row.get::<_, Option<String>>(10)?,
        optional_text_column(row, 11)?,
    );
    let workflow: WorkflowIdentity = decode_quoted(&row.9)?;
    Ok(Claim {
        id: ClaimId::from(row.0),
        issue: row.1,
        root: ClaimId::from(row.2),
        parent: row.3.map(ClaimId::from),
        repo: RepoId::from(row.4),
        target_branch: BranchName::from(row.5),
        spec: SpecVersionRef {
            spec_id: SpecId::from(row.6),
            version: row.7,
        },
        authorization_version: row.8,
        workflow,
        closure: row
            .11
            .as_deref()
            .map(|source| {
                let kind = required(row.10, "closure_kind")?;
                if kind == "reject" {
                    decode_reject(source, serde_json::from_value)
                } else {
                    decode(source)
                }
            })
            .transpose()?,
    })
}

pub fn recent_closures(
    connection: &Connection,
    before: Option<ClosureCursorView>,
    limit: u32,
) -> Result<Vec<ClosureView>, StoreError> {
    let mut result = Vec::new();
    visit_recent_closures(connection, before, limit, |row| {
        result.push(row);
        Ok(())
    })?;
    Ok(result)
}

/// 只排序列號。保持外層查詢開啟，在同一份 SQLite snapshot 逐筆讀取完整結案資料。
pub fn visit_recent_closures(
    connection: &Connection,
    before: Option<ClosureCursorView>,
    limit: u32,
    mut visit: impl FnMut(ClosureView) -> Result<(), StoreError>,
) -> Result<(), StoreError> {
    let mut statement = connection.prepare_cached(
        "SELECT rowid
         FROM claims WHERE closure_kind IS NOT NULL
         AND (?1 IS NULL OR coalesce(closure_unix, 0) < ?1 OR (coalesce(closure_unix, 0) = ?1 AND closure_seq < ?2))
         ORDER BY coalesce(closure_unix, 0) DESC, closure_seq DESC LIMIT ?3",
    )?;
    let timestamp = before.map(|cursor| cursor.closure_unix.min(i64::MAX as u64) as i64);
    let sequence = before.map(|cursor| cursor.closure_seq.0.min(i64::MAX as u64) as i64);
    let mut rows = statement.query(params![timestamp, sequence, limit])?;
    let mut detail = connection.prepare_cached(
        "SELECT claim_id, closure_kind, closure_json, closure_unix, closure_seq,
                repo, target_branch, issue_ref, parent_claim_id, root_claim_id
         FROM claims WHERE rowid = ?1",
    )?;
    while let Some(id) = rows.next()? {
        let mut entry = detail.query([id.get::<_, i64>(0)?])?;
        let row = entry.next()?.ok_or(rusqlite::Error::QueryReturnedNoRows)?;
        let claim: String = row.get(0)?;
        let kind = text_column(row, 1)?;
        let payload = text_column(row, 2)?;
        let closure_unix = row.get(3)?;
        let closure_seq = row.get(4)?;
        let repo: String = row.get(5)?;
        let target_branch: String = row.get(6)?;
        let issue = row.get(7)?;
        let parent: Option<String> = row.get(8)?;
        let root: String = row.get(9)?;
        let closure = match kind.as_ref() {
            "done" => serde_json::from_str(&payload)?,
            "reject" => serde_json::from_value(tagged_reject(&payload)?)?,
            _ => return Err(StoreError::InvalidData("結案資料不一致".into())),
        };
        visit(ClosureView {
            claim: ClaimId::from(claim),
            closure,
            closure_unix,
            closure_seq: seq(closure_seq)?,
            repo: RepoId::from(repo),
            target_branch: BranchName::from(target_branch),
            issue,
            parent: parent.map(ClaimId::from),
            root: ClaimId::from(root),
        })?;
    }
    Ok(())
}

pub(crate) fn load_claim_row_is_open(
    connection: &Connection,
    claim_id: &ClaimId,
) -> Result<bool, StoreError> {
    Ok(connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM claims WHERE claim_id = ?1 AND closure_kind IS NULL)",
        [claim_id.as_ref()],
        |row| row.get(0),
    )?)
}

// 在 SQLite 的文字欄位仍可借用時解碼。保留欄位讀取和內容解析兩層錯誤，
// 父 claim 的 plan 允許內容無法解析，但不能忽略 SQL 或欄位型別錯誤。
fn read_definition<T: DeserializeOwned>(row: &Row<'_>) -> rusqlite::Result<Result<T, StoreError>> {
    Ok(decode(&text_column(row, 0)?))
}

const SELECT_LATEST_PLAN: &str =
    "SELECT content_json FROM plans WHERE claim_id = ?1 ORDER BY revision DESC LIMIT 1";

pub fn load_workflow(
    connection: &Connection,
    identity: &WorkflowIdentity,
) -> Result<Workflow, StoreError> {
    let key = workflow_identity_text(identity)?;
    let workflow: Workflow = connection.query_row(
        "SELECT definition_json FROM workflows WHERE workflow_identity = ?1",
        [&key],
        read_definition,
    )??;
    if workflow.identity() != *identity {
        return Err(StoreError::InvalidData(format!(
            "workflow definition 與 identity 不一致：{key}"
        )));
    }
    Ok(workflow)
}

fn load_spec(connection: &Connection, id: &SpecId, version: u32) -> Result<Spec, StoreError> {
    let spec: Spec = connection.query_row(
        "SELECT content_json FROM specs WHERE spec_id = ?1 AND version = ?2",
        params![id.as_ref(), version],
        read_definition,
    )??;
    if spec.id != *id || spec.version != version {
        return Err(StoreError::InvalidData(format!(
            "spec row 身分與版本不一致：預期 {id} v{version}，實際 {} v{}",
            spec.id, spec.version
        )));
    }
    Ok(spec)
}

fn load_authorization(
    connection: &Connection,
    claim: &ClaimId,
    version: u32,
) -> Result<Authorization, StoreError> {
    connection.query_row(
        "SELECT content_json FROM authorization WHERE claim_id = ?1 AND version = ?2",
        params![claim.as_ref(), version],
        read_definition,
    )?
}

pub fn load_candidates(
    connection: &Connection,
    claim: &ClaimId,
) -> Result<Vec<Candidate>, StoreError> {
    load_matching_candidates(connection, claim, &|_| true)
}

/// 依原順序驗證全部 candidate，只保留符合條件的資料。
pub fn load_matching_candidates(
    connection: &Connection,
    claim: &ClaimId,
    keep: &dyn Fn(&CandidateId) -> bool,
) -> Result<Vec<Candidate>, StoreError> {
    let mut statement = connection.prepare(
        "SELECT candidate_id, kind, tree_id, base_commit, work_diff_id, content_hash, artifact_type, spec_version, lineage_json, acceptance_json FROM candidates WHERE claim_id = ?1 ORDER BY created_seq, candidate_id",
    )?;
    let mut rows = statement.query([claim.as_ref()])?;
    let mut candidates = Vec::new();
    while let Some(row) = rows.next()? {
        let id = text_column(row, 0)?;
        let kind = text_column(row, 1)?;
        let tree: Option<String> = row.get(2)?;
        let base: Option<String> = row.get(3)?;
        let work_diff: Option<String> = row.get(4)?;
        let hash = optional_text_column(row, 5)?;
        let artifact_type = row.get(6)?;
        let version = row.get(7)?;
        let lineage = text_column(row, 8)?;
        let acceptance = optional_text_column(row, 9)?;
        let identity = match kind.as_ref() {
            "git" => CandidateIdentity::Git {
                tree: TreeId::from(required(tree, "candidate tree_id")?),
                base: CommitId::from(required(base, "candidate base_commit")?),
                work_diff: WorkDiffId::from(required(work_diff, "candidate work_diff_id")?),
            },
            "blob" => CandidateIdentity::Blob {
                content_hash: digest(&required(hash, "candidate content_hash")?)?,
                artifact_type: required(artifact_type, "candidate artifact_type")?,
            },
            kind => {
                return Err(StoreError::InvalidData(format!(
                    "未知 candidate kind：{kind}"
                )))
            }
        };
        let lineage: Lineage = decode(&lineage)?;
        let accepted: Option<AcceptanceRecord> = acceptance.as_deref().map(decode).transpose()?;
        let candidate = Candidate::new(claim.clone(), identity, version, lineage, accepted);
        if candidate.id.as_ref() != id.as_ref() {
            return Err(StoreError::InvalidData(format!(
                "candidate identity digest 不一致：{}",
                id
            )));
        }
        // 先完整驗證每一列，再決定是否要保留。
        if keep(&candidate.id) {
            candidates.push(candidate);
        }
    }
    Ok(candidates)
}

fn required<T>(value: Option<T>, name: &str) -> Result<T, StoreError> {
    value.ok_or_else(|| StoreError::InvalidData(format!("缺少必要欄位：{name}")))
}

pub fn load_ship_candidates(
    connection: &Connection,
    claim: &ClaimId,
) -> Result<Vec<ShipCandidate>, StoreError> {
    let mut statement = connection.prepare(
        "SELECT ship_candidate_id, source_candidate_id, repo, target_branch, expected_target_commit, strategy, result_tree, conflict_json, created_seq FROM ship_candidates WHERE claim_id = ?1 ORDER BY created_seq, ship_candidate_id",
    )?;
    let rows = statement.query_map([claim.as_ref()], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, String>(3)?,
            row.get::<_, String>(4)?,
            row.get::<_, String>(5)?,
            row.get::<_, String>(6)?,
            row.get::<_, Option<String>>(7)?,
            row.get::<_, i64>(8)?,
        ))
    })?;
    rows.map(|row| {
        let row = row?;
        let candidate = ShipCandidate::new(
            claim.clone(),
            CandidateId::from(row.1),
            TargetTip {
                repo: RepoId::from(row.2),
                branch: BranchName::from(row.3),
                commit: CommitId::from(row.4),
            },
            decode_quoted(&row.5)?,
            TreeId::from(row.6),
            row.7.as_deref().map(decode::<ConflictInfo>).transpose()?,
            seq(row.8)?,
        );
        if candidate.id.as_ref() != row.0 {
            return Err(StoreError::InvalidData(
                "ship candidate identity 不一致".into(),
            ));
        }
        Ok(candidate)
    })
    .collect()
}

pub fn load_decisions(
    connection: &Connection,
    claim: &ClaimId,
) -> Result<Vec<Decision>, StoreError> {
    let mut statement = connection.prepare(
        "SELECT decision_id, claim_id, kind, content_json, created_seq FROM decisions WHERE claim_id = ?1 ORDER BY created_seq, decision_id",
    )?;
    let mut rows = statement.query([claim.as_ref()])?;
    let mut decisions = Vec::new();
    while let Some(row) = rows.next()? {
        decisions.push(read_decision(row)?);
    }
    Ok(decisions)
}

fn read_decision(row: &Row<'_>) -> Result<Decision, StoreError> {
    let id: String = row.get(0)?;
    let claim: Option<String> = row.get(1)?;
    let kind = text_column(row, 2)?;
    let content = text_column(row, 3)?;
    let created = row.get(4)?;
    Ok(Decision {
        id: DecisionId::from(id),
        claim: claim.map(ClaimId::from),
        kind: if kind == "reject" {
            decode_reject(&content, reject_decision)?
        } else {
            decode::<DecisionKind>(&content)?
        },
        seq: seq(created)?,
    })
}

pub fn load_jobs(connection: &Connection, claim: &ClaimId) -> Result<Vec<Job>, StoreError> {
    let mut jobs = Vec::new();
    visit_jobs(connection, claim, &mut |job| jobs.push(job))?;
    Ok(jobs)
}

/// 同一個 job 與 attempt 取第一筆。命中後仍讀完，以保留其餘歷史列的錯誤。
pub fn load_job(
    connection: &Connection,
    claim: &ClaimId,
    reference: &JobRef,
) -> Result<Option<Job>, StoreError> {
    let mut found = None;
    visit_jobs(connection, claim, &mut |job| {
        if found.is_none() && job.r#ref == *reference {
            found = Some(job);
        }
    })?;
    Ok(found)
}

/// 依 load_jobs 的次序逐筆解碼。遇到錯誤時，呼叫端須丟棄這次已收集的結果。
pub fn visit_jobs(
    connection: &Connection,
    claim: &ClaimId,
    visit: &mut dyn FnMut(Job),
) -> Result<(), StoreError> {
    let mut statement = connection.prepare_cached(
        "SELECT job_id, attempt, stage_id, persona, agent_harness, agent_model, shell, stage_contract_digest, input_manifest_json, reservation_id, generation, state, is_current, terminal_collected, runtime_instance_id, pid, process_start_time, process_group_id, nonce FROM jobs WHERE claim_id = ?1 ORDER BY created_seq, job_id, attempt",
    )?;
    // 同一份查詢常有連續的 job 共用短輸入。只保留一筆完整文字，逐位元組相等才重用。
    let mut previous = String::new();
    let mut cached = None;
    let rows = statement.query_and_then([claim.as_ref()], |row| {
        // 先按原欄位順序取值，再解析內容，保留欄位型別錯誤的優先順序。
        let job: String = row.get(0)?;
        let attempt = row.get(1)?;
        let stage: String = row.get(2)?;
        let persona = text_column(row, 3)?;
        let harness = row.get(4)?;
        let model = row.get(5)?;
        let shell = text_column(row, 6)?;
        let contract = text_column(row, 7)?;
        let manifest = text_column(row, 8)?;
        let reservation: String = row.get(9)?;
        let generation = row.get(10)?;
        let state = text_column(row, 11)?;
        let current: i64 = row.get(12)?;
        let collected: i64 = row.get(13)?;
        let runtime = row.get(14)?;
        let pid = row.get(15)?;
        let start = row.get(16)?;
        let group = row.get(17)?;
        let nonce = row.get(18)?;

        let input = match &cached {
            Some(input) if previous == manifest => InputManifest::clone(input),
            _ => {
                let value: InputManifest = decode(&manifest)?;
                if manifest.len() <= 1024 {
                    if previous == manifest {
                        cached = Some(value.clone());
                    } else {
                        previous.clear();
                        previous.push_str(&manifest);
                        cached = None;
                    }
                }
                value
            }
        };
        let last_runtime = runtime_from_parts(runtime, pid, start, group, nonce)?;
        let state = match state.as_ref() {
            "ready" => JobState::Ready,
            "launched" => JobState::Launched(required(last_runtime.clone(), "launched runtime")?),
            "terminal" => JobState::Terminal {
                collected: collected != 0,
            },
            state => return Err(StoreError::InvalidData(format!("未知 job state：{state}"))),
        };
        let stage_contract_digest = digest(&contract)?;
        Ok(Job {
            r#ref: JobRef {
                job: JobId::from(job),
                attempt,
            },
            claim: claim.clone(),
            stage: StageId::from(stage),
            // 只直接辨識資料庫的標準標籤。跳脫與錯誤值保留完整的 JSON 解碼路徑。
            persona: match persona.as_ref() {
                "planner" => Persona::Planner,
                "builder" => Persona::Builder,
                "reviewer" => Persona::Reviewer,
                _ => decode_quoted(&persona)?,
            },
            agent_model: AgentModel { harness, model },
            shell: match shell.as_ref() {
                "bash" => Shell::Bash,
                "powershell" => Shell::PowerShell,
                _ => decode_quoted(&shell)?,
            },
            stage_contract_digest,
            input,
            reservation: ReservationId::from(reservation),
            generation,
            state,
            last_runtime_envelope: last_runtime,
            current: current != 0,
        })
    })?;
    for job in rows {
        visit(job?);
    }
    Ok(())
}

fn runtime_from_parts(
    runtime: Option<String>,
    pid: Option<i64>,
    start: Option<i64>,
    group: Option<i64>,
    nonce: Option<String>,
) -> Result<Option<RuntimeEnvelope>, StoreError> {
    match (runtime, pid, start, group, nonce) {
        (None, None, None, None, None) => Ok(None),
        (
            Some(runtime_instance_id),
            Some(pid),
            Some(process_start_time),
            Some(process_group_id),
            Some(nonce),
        ) => Ok(Some(RuntimeEnvelope {
            runtime_instance_id,
            pid: u64::try_from(pid)
                .map_err(|_| StoreError::InvalidData("runtime pid 為負值".into()))?,
            process_start_time: u64::try_from(process_start_time)
                .map_err(|_| StoreError::InvalidData("runtime start 為負值".into()))?,
            process_group_id: u64::try_from(process_group_id)
                .map_err(|_| StoreError::InvalidData("runtime group 為負值".into()))?,
            nonce,
        })),
        _ => Err(StoreError::InvalidData("執行環境資料欄位不完整".into())),
    }
}

pub fn load_snapshot(connection: &Connection, id: &SnapshotId) -> Result<Snapshot, StoreError> {
    let mut statement = connection.prepare_cached(
        "SELECT kind, observed_seq, body_json, body_digest FROM snapshots WHERE snapshot_id = ?1",
    )?;
    let mut rows = statement.query([id.as_ref()])?;
    let row = rows.next()?.ok_or(rusqlite::Error::QueryReturnedNoRows)?;
    let kind = text_column(row, 0)?;
    let (observed, body, digest) = snapshot_fields(row, None)?;
    let kind = decode_quoted(&kind)?;
    let (observed_seq, body) =
        verify_snapshot(kind, observed, &body, &digest, id.as_ref(), &mut Vec::new())?;
    Ok(Snapshot {
        id: id.clone(),
        kind,
        observed_seq,
        body,
    })
}

pub(crate) fn snapshot_tags(snapshot: SnapshotKind) -> (&'static str, &'static str) {
    use thala_domain::snapshot::FreshnessClass;
    let kind = match snapshot {
        SnapshotKind::GitTargetTip => "git_target_tip",
        SnapshotKind::PullRequest => "pull_request",
        SnapshotKind::Quota => "quota",
        SnapshotKind::AgentCapability => "agent_capability",
        SnapshotKind::ProviderStatus => "provider_status",
        SnapshotKind::SkillList => "skill_list",
    };
    let freshness = match snapshot.freshness_class() {
        FreshnessClass::ResourceRace => "resource_race",
        FreshnessClass::Correctness => "correctness",
    };
    (kind, freshness)
}

// 正常讀取直接借用 SQLite 的 UTF-8 資料。型別或編碼有誤時保留 rusqlite 的原錯誤。
pub(crate) fn text_column<'a>(row: &'a Row<'_>, column: usize) -> rusqlite::Result<Cow<'a, str>> {
    match row.get_ref(column)?.as_str() {
        Ok(text) => Ok(Cow::Borrowed(text)),
        Err(_) => row.get::<_, String>(column).map(Cow::Owned),
    }
}

fn optional_text_column<'a>(
    row: &'a Row<'_>,
    column: usize,
) -> rusqlite::Result<Option<Cow<'a, str>>> {
    match row.get_ref(column)? {
        rusqlite::types::ValueRef::Null => Ok(None),
        _ => text_column(row, column).map(Some),
    }
}

fn snapshot_fields<'a>(
    row: &'a Row<'_>,
    observed: Option<i64>,
) -> rusqlite::Result<(i64, Cow<'a, str>, Cow<'a, str>)> {
    let observed = match observed {
        Some(seq) => seq,
        None => row.get(1)?,
    };
    Ok((observed, text_column(row, 2)?, text_column(row, 3)?))
}

fn verify_snapshot(
    kind: SnapshotKind,
    observed: i64,
    body_json: &str,
    body_digest: &str,
    id: &str,
    buffer: &mut Vec<u8>,
) -> Result<(Seq, SnapshotBody), StoreError> {
    let body: SnapshotBody = decode(body_json)?;
    let observed_seq = seq(observed)?;
    let (expected_id, expected_digest) = Snapshot::digests_in(kind, observed_seq, &body, buffer)
        .map_err(|error| StoreError::InvalidData(error.to_string()))?;
    if !expected_id.matches_hex(id) {
        return Err(StoreError::InvalidData("snapshot id 不符合 body".into()));
    }
    if !expected_digest.matches_hex(body_digest) {
        return Err(StoreError::InvalidData(
            "snapshot body digest 不一致".into(),
        ));
    }
    Ok((observed_seq, body))
}

/// Read the immutable skill-list snapshot referenced by a job's launch-time digest.
pub fn load_skill_list_by_digest(
    connection: &Connection,
    wanted: &Digest,
) -> Result<Option<SkillListSnapshot>, StoreError> {
    let snapshot_id: Option<String> = connection
        .query_row(
            "SELECT s.snapshot_id FROM snapshots s
             WHERE s.kind = 'skill_list' AND s.body_digest = ?1
               AND NOT EXISTS (
                 SELECT 1 FROM isolated_snapshots i WHERE i.snapshot_id = s.snapshot_id
               )
             ORDER BY s.observed_seq DESC, s.snapshot_id LIMIT 1",
            [wanted.to_string()],
            |row| row.get(0),
        )
        .optional()?;
    let Some(snapshot_id) = snapshot_id else {
        return Ok(None);
    };
    let snapshot =
        load_snapshot(connection, &SnapshotId::from(snapshot_id.clone())).map_err(|error| {
            StoreError::InvalidData(format!(
                "skill_list snapshot {snapshot_id} 載入失敗：{error}"
            ))
        })?;
    match snapshot.body {
        SnapshotBody::SkillList(list) if list.list_digest() == *wanted => Ok(Some(list)),
        SnapshotBody::SkillList(_) => Err(StoreError::InvalidData(format!(
            "skill_list snapshot {snapshot_id} digest 不一致"
        ))),
        _ => Err(StoreError::InvalidData(format!(
            "skill_list snapshot {snapshot_id} kind 與 body 不一致"
        ))),
    }
}

pub fn load_evidence(
    connection: &Connection,
    claim: &ClaimId,
) -> Result<Vec<Evidence>, StoreError> {
    let mut items = Vec::new();
    visit_evidence(connection, claim, &mut |item| items.push(item))?;
    Ok(items)
}

/// 取第一筆符合識別碼的 evidence，仍完整核對其餘資料。
pub fn load_evidence_by_id(
    connection: &Connection,
    claim: &ClaimId,
    id: &EvidenceId,
) -> Result<Option<Evidence>, StoreError> {
    let mut first = None;
    visit_evidence(connection, claim, &mut |item| {
        if first.is_none() && item.id == *id {
            first = Some(item);
        }
    })?;
    Ok(first)
}

// 命中後仍按原序核對其餘欄位與資料列，保留先前整批讀取時的錯誤。
fn visit_evidence(
    connection: &Connection,
    claim: &ClaimId,
    visit: &mut dyn FnMut(Evidence),
) -> Result<(), StoreError> {
    let mut statement = connection.prepare(
        "SELECT evidence_id, subject_kind, subject_id, subject_right_id, producer_kind, gate_identity,
                review_round, origin_job_id, origin_attempt, criteria_json, required_surfaces_json,
                verdict, winner_candidate_id, findings_json, provenance_json, freshness_json, accepted
         FROM evidence WHERE claim_id = ?1 ORDER BY created_seq, evidence_id",
    )?;
    let mut rows = statement.query([claim.as_ref()])?;
    while let Some(row) = rows.next()? {
        let id: String = row.get(0)?;
        let subject_kind = text_column(row, 1)?;
        let subject_id: String = row.get(2)?;
        let right: Option<String> = row.get(3)?;
        let producer_kind = text_column(row, 4)?;
        let gate_identity = optional_text_column(row, 5)?;
        let round = row.get(6)?;
        let job: String = row.get(7)?;
        let attempt = row.get(8)?;
        let criteria = text_column(row, 9)?;
        let surfaces = text_column(row, 10)?;
        let verdict = text_column(row, 11)?;
        let winner: Option<String> = row.get(12)?;
        let findings = text_column(row, 13)?;
        let provenance = text_column(row, 14)?;
        let freshness = optional_text_column(row, 15)?;
        let accepted: i64 = row.get(16)?;
        let subject = match subject_kind.as_ref() {
            "candidate" => EvidenceSubject::Candidate(CandidateId::from(subject_id)),
            "ship_candidate" => EvidenceSubject::ShipCandidate(ShipCandidateId::from(subject_id)),
            "spec" => {
                let (id, version) = subject_id.split_once(':').ok_or_else(|| {
                    StoreError::InvalidData("spec evidence subject 無版本".into())
                })?;
                EvidenceSubject::Spec(SpecVersionRef {
                    spec_id: SpecId::from(id),
                    version: version.parse().map_err(|error| {
                        StoreError::InvalidData(format!("spec version 無效：{error}"))
                    })?,
                })
            }
            "candidate_pair" => EvidenceSubject::CandidatePair {
                left: CandidateId::from(subject_id),
                right: CandidateId::from(required(right, "candidate pair right id")?),
            },
            "plan" => {
                let (plan, revision) = subject_id.rsplit_once('@').ok_or_else(|| {
                    StoreError::InvalidData("plan evidence subject 無 revision".into())
                })?;
                EvidenceSubject::Plan {
                    plan: PlanId::from(plan),
                    revision: revision.parse().map_err(|error| {
                        StoreError::InvalidData(format!("plan revision 無效：{error}"))
                    })?,
                }
            }
            kind => {
                return Err(StoreError::InvalidData(format!(
                    "未知 evidence subject kind：{kind}"
                )))
            }
        };
        let producer = match producer_kind.as_ref() {
            "gate" => EvidenceProducer::Gate {
                identity: thala_domain::gate::GateIdentity(digest(&required(
                    gate_identity,
                    "gate identity",
                )?)?),
            },
            "reviewer" => EvidenceProducer::Reviewer {
                round: required(round, "review round")?,
            },
            kind => {
                return Err(StoreError::InvalidData(format!(
                    "未知 evidence producer kind：{kind}"
                )))
            }
        };
        let verdict = match verdict.as_ref() {
            "pass" => EvidenceVerdict::Pass,
            "fail" => EvidenceVerdict::Fail {
                findings: decode(&findings)?,
            },
            "preferred" => EvidenceVerdict::Preferred {
                winner: CandidateId::from(required(winner, "preferred winner")?),
            },
            value => {
                return Err(StoreError::InvalidData(format!(
                    "未知 evidence verdict：{value}"
                )))
            }
        };
        visit(Evidence {
            id: EvidenceId::from(id),
            claim: claim.clone(),
            subject,
            producer,
            criteria: decode::<BTreeSet<AcceptanceCriterionId>>(&criteria)?,
            required_surfaces: decode::<BTreeMap<Surface, Digest>>(&surfaces)?,
            verdict,
            origin: JobRef {
                job: JobId::from(job),
                attempt,
            },
            provenance: decode::<Provenance>(&provenance)?,
            freshness: freshness
                .as_deref()
                .map(decode::<FreshnessRule>)
                .transpose()?,
            accepted: accepted != 0,
        });
    }
    Ok(())
}

pub fn load_judgments(
    connection: &Connection,
    claim: &ClaimId,
) -> Result<Vec<Judgment>, StoreError> {
    let mut statement = connection.prepare(
        "SELECT judgment_id, request_json, reply_kind, answer_json, qualification_json, outcome, ask_reason, created_seq FROM judgements WHERE claim_id = ?1 ORDER BY created_seq, judgment_id",
    )?;
    let rows = statement.query_map([claim.as_ref()], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, Option<String>>(3)?,
            row.get::<_, Option<String>>(4)?,
            row.get::<_, String>(5)?,
            row.get::<_, Option<String>>(6)?,
            row.get::<_, i64>(7)?,
        ))
    })?;
    rows.map(|row| {
        let row = row?;
        let request: JudgmentRequest = decode(&row.1)?;
        let outcome = match row.5.as_str() {
            "adopted" => JudgmentOutcome::Adopted,
            "fallback" => JudgmentOutcome::Fallback,
            "ask_main_agent" if row.6.as_deref() == Some("key_mismatch") => {
                decode::<JudgmentOutcome>(
                    required(row.4.clone(), "key mismatch outcome")?.as_str(),
                )?
            }
            "ask_main_agent" => JudgmentOutcome::AskMainAgent(match row.6.as_deref() {
                Some("unavailable") => AskReason::Unavailable,
                Some("not_qualified") => AskReason::NotQualified,
                Some("not_authorized") => AskReason::NotAuthorized,
                Some("no_deterministic_rule") => AskReason::NoDeterministicRule,
                other => {
                    return Err(StoreError::InvalidData(format!(
                        "未知 ask_reason：{other:?}"
                    )))
                }
            }),
            value => {
                return Err(StoreError::InvalidData(format!(
                    "未知 judgment outcome：{value}"
                )))
            }
        };
        let reply = match row.2.as_str() {
            "answer" => {
                let qualification: QualificationKey = match &outcome {
                    JudgmentOutcome::AskMainAgent(AskReason::KeyMismatch { replied, .. }) => {
                        replied.clone()
                    }
                    _ => decode(&required(row.4, "judgment qualification")?)?,
                };
                JudgmentReply::Answer {
                    value: decode(&required(row.3, "judgment answer")?)?,
                    qualification,
                }
            }
            "unavailable" => JudgmentReply::Unavailable,
            "not_qualified" => JudgmentReply::NotQualified,
            value => {
                return Err(StoreError::InvalidData(format!(
                    "未知 judgment reply kind：{value}"
                )))
            }
        };
        Ok(Judgment {
            id: JudgmentId::from(row.0),
            request,
            reply,
            outcome,
            seq: seq(row.7)?,
        })
    })
    .collect()
}

pub fn load_git_operations(
    connection: &Connection,
    claim: &ClaimId,
) -> Result<Vec<GitOperation>, StoreError> {
    let mut statement = connection.prepare(
        "SELECT operation_id, kind, expected_source_commit, repo, target_branch, expected_target_commit, strategy, expected_result_kind, expected_result_id, ship_candidate_id, requested_seq, result_kind, receipt_commit, receipt_tree, receipt_strategy, result_ship_candidate_id, result_pr_number, failure_json, completed_seq, result_candidate_id, result_tree, result_work_diff_id, (SELECT touched_paths_json FROM candidates WHERE candidate_id = git_operations.result_candidate_id), candidate_id, child_candidate_id FROM git_operations WHERE claim_id = ?1 ORDER BY requested_seq, operation_id",
    )?;
    let rows = statement.query_map([claim.as_ref()], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, Option<String>>(2)?,
            row.get::<_, Option<String>>(3)?,
            row.get::<_, Option<String>>(4)?,
            row.get::<_, Option<String>>(5)?,
            row.get::<_, Option<String>>(6)?,
            row.get::<_, Option<String>>(7)?,
            row.get::<_, Option<String>>(8)?,
            row.get::<_, Option<String>>(9)?,
            row.get::<_, i64>(10)?,
            row.get::<_, Option<String>>(11)?,
            row.get::<_, Option<String>>(12)?,
            row.get::<_, Option<String>>(13)?,
            row.get::<_, Option<String>>(14)?,
            row.get::<_, Option<String>>(15)?,
            row.get::<_, Option<i64>>(16)?,
            row.get::<_, Option<String>>(17)?,
            row.get::<_, Option<i64>>(18)?,
            row.get::<_, Option<String>>(19)?,
            row.get::<_, Option<String>>(20)?,
            row.get::<_, Option<String>>(21)?,
            row.get::<_, Option<String>>(22)?,
            row.get::<_, Option<String>>(23)?,
            row.get::<_, Option<String>>(24)?,
        ))
    })?;
    rows.map(|row| {
        let row = row?;
        let expected_target = match (row.3, row.4, row.5) {
            (Some(repo), Some(branch), Some(commit)) => Some(TargetTip {
                repo: RepoId::from(repo),
                branch: BranchName::from(branch),
                commit: CommitId::from(commit),
            }),
            (None, None, None) => None,
            _ => {
                return Err(StoreError::InvalidData(
                    "git operation expected target 欄位不完整".into(),
                ))
            }
        };
        let strategy: Option<MergeStrategy> = row
            .6
            .as_deref()
            .map(decode_quoted)
            .transpose()?;
        let expected_result = match (row.7.as_deref(), row.8) {
            (Some("merge_commit"), Some(value)) => {
                Some(ExpectedResult::MergeCommit(CommitId::from(value)))
            }
            (Some("result_tree"), Some(value)) => {
                Some(ExpectedResult::ResultTree(TreeId::from(value)))
            }
            (None, None) => None,
            _ => {
                return Err(StoreError::InvalidData(
                    "git operation expected result 欄位不完整".into(),
                ))
            }
        };
        let operation_candidate = row.23.as_deref().map(CandidateId::from);
        let ship_candidate = row.9.as_deref().map(ShipCandidateId::from).or_else(|| {
            if row.1 != "form_ship_candidate" {
                return None;
            }
            let source = operation_candidate.as_ref()?;
            let target = expected_target.as_ref()?;
            let strategy = strategy?;
            // The frozen M1 DDL has an immediate FK from request ship_candidate_id to the
            // result fact. Reconstruct the deterministic identity from the immutable request
            // fields while the operation is pending; the result transaction later writes the
            // ShipCandidate fact and result-side FK together.
            Some(ShipCandidateId(
                Digest::of(&(source, target, strategy)).to_string(),
            ))
        });
        let result = match row.11.as_deref() {
            None => None,
            Some("succeeded") => {
                let (receipt, resync, archive) = if row.1 == "resync" {
                    let (Some(commit), Some(candidate), Some(tree), Some(work_diff), Some(paths)) =
                        (row.12, row.19, row.20, row.21, row.22)
                    else {
                        return Err(StoreError::InvalidData(
                            "Resync receipt 或 result candidate 欄位不完整".into(),
                        ));
                    };
                    if row.13.is_some() || row.14.is_some() {
                        return Err(StoreError::InvalidData(
                            "Resync 不可攜帶 merge receipt 欄位".into(),
                        ));
                    }
                    let candidate_exists: bool = connection.query_row(
                        "SELECT EXISTS(SELECT 1 FROM candidates WHERE candidate_id = ?1 AND claim_id = ?2 AND accepted_operation_id = ?3)",
                        params![candidate, claim.as_ref(), row.0],
                        |value| value.get(0),
                    )?;
                    if !candidate_exists {
                        return Err(StoreError::InvalidData(
                            "Resync result candidate 不存在或 operation 綁定不一致".into(),
                        ));
                    }
                    (
                        None,
                        Some(thala_domain::git_operation::ResyncReceipt {
                            commit: CommitId::from(commit),
                            tree: TreeId::from(tree),
                            work_diff: WorkDiffId::from(work_diff),
                            touched_paths: decode(&paths)?,
                        }),
                        None,
                    )
                } else if row.1 == "archive" {
                    if row.13.is_some() || row.14.is_some() {
                        return Err(StoreError::InvalidData(
                            "Archive 不可攜帶 merge receipt 欄位".into(),
                        ));
                    }
                    let archive = match (row.12, row.19, row.20, row.21, row.22) {
                        (Some(commit), Some(candidate), Some(tree), Some(work_diff), Some(paths)) => {
                            let candidate_exists: bool = connection.query_row(
                                "SELECT EXISTS(SELECT 1 FROM candidates WHERE candidate_id = ?1 AND claim_id = ?2 AND accepted_operation_id = ?3)",
                                params![candidate, claim.as_ref(), row.0],
                                |value| value.get(0),
                            )?;
                            if !candidate_exists {
                                return Err(StoreError::InvalidData(
                                    "Archive result candidate 不存在或 operation 綁定不一致".into(),
                                ));
                            }
                            Some(thala_domain::git_operation::ArchiveReceipt {
                                commit: CommitId::from(commit),
                                tree: TreeId::from(tree),
                                work_diff: WorkDiffId::from(work_diff),
                                touched_paths: decode(&paths)?,
                            })
                        }
                        (None, None, None, None, None) => None,
                        _ => {
                            return Err(StoreError::InvalidData(
                                "Archive receipt 或 result candidate 欄位不完整".into(),
                            ))
                        }
                    };
                    (None, None, archive)
                } else {
                    let receipt = match (row.12, row.13, row.14) {
                        (Some(commit), Some(tree), Some(strategy)) => Some(MergeReceipt {
                            commit: CommitId::from(commit),
                            tree: TreeId::from(tree),
                            strategy_used: decode_quoted(&strategy)?,
                        }),
                        (None, None, None) => None,
                        _ => {
                            return Err(StoreError::InvalidData("merge receipt 欄位不完整".into()))
                        }
                    };
                    if row.19.is_some() || row.20.is_some() || row.21.is_some() {
                        return Err(StoreError::InvalidData(
                            "非 Resync／Archive 操作不可有 result candidate 欄位".into(),
                        ));
                    }
                    (receipt, None, None)
                };
                Some(GitOperationResult::Succeeded {
                    receipt,
                    ship_candidate: row.15.map(ShipCandidateId::from),
                    pr_number: row
                        .16
                        .map(|value| {
                            u64::try_from(value)
                                .map_err(|_| StoreError::InvalidData("PR number 為負值".into()))
                        })
                        .transpose()?,
                    resync,
                    archive,
                    completed_seq: seq(required(row.18, "git operation completed_seq")?)?,
                })
            }
            Some("failed") => Some(GitOperationResult::Failed {
                failure: decode(&required(row.17, "git operation failure")?)?,
                completed_seq: seq(required(row.18, "git operation completed_seq")?)?,
            }),
            Some(value) => {
                return Err(StoreError::InvalidData(format!(
                    "未知 git operation result：{value}"
                )))
            }
        };
        Ok(GitOperation {
            id: OperationId::from(row.0),
            claim: claim.clone(),
            kind: decode_quoted(&row.1)?,
            expected_source: row.2.map(CommitId::from),
            expected_target,
            strategy,
            expected_result,
            ship_candidate,
            candidate: operation_candidate,

            child_candidate: row.24.map(CandidateId::from),

            requested_seq: seq(row.10)?,
            result,
        })
    })
    .collect()
}

pub fn load_job_results(
    connection: &Connection,
    claim: &ClaimId,
) -> Result<Vec<JobResult>, StoreError> {
    let mut results = Vec::new();
    visit_job_results(connection, claim, &mut |result| results.push(result))?;
    Ok(results)
}

/// 依 load_job_results 的次序逐筆解碼。遇到錯誤時，呼叫端須丟棄這次已收集的結果。
pub fn visit_job_results(
    connection: &Connection,
    claim: &ClaimId,
    visit: &mut dyn FnMut(JobResult),
) -> Result<(), StoreError> {
    // 與最近結案相同，只排序列號，外層查詢開啟期間沿用同一份 snapshot。
    let mut statement = connection.prepare(
        "SELECT r.rowid
         FROM job_results r JOIN jobs j ON j.job_id = r.job_id AND j.attempt = r.attempt
         WHERE j.claim_id = ?1 ORDER BY r.result_seq, r.job_id, r.attempt",
    )?;
    let mut rows = statement.query([claim.as_ref()])?;
    let mut detail = connection.prepare(
        "SELECT binding_json, outcome, payload_json, failure_class, used_skills_json,
                result_seq, terminal_exit FROM job_results WHERE rowid = ?1",
    )?;
    while let Some(id) = rows.next()? {
        let mut result = detail.query([id.get::<_, i64>(0)?])?;
        let row = result.next()?.ok_or(rusqlite::Error::QueryReturnedNoRows)?;
        // 先依欄位順序核對型別，再按原本順序解析 JSON。
        let binding = text_column(row, 0)?;
        let outcome = text_column(row, 1)?;
        let payload = optional_text_column(row, 2)?;
        let failure = optional_text_column(row, 3)?;
        let skills = text_column(row, 4)?;
        let result_seq = row.get(5)?;
        let terminal_exit = row.get(6)?;
        let outcome = match outcome.as_ref() {
            "completed" => JobOutcome::Completed {
                payload: decode(&required(payload, "completed job payload")?)?,
            },
            "failed" => {
                JobOutcome::Failed(decode_quoted(&required(failure, "job failure class")?)?)
            }
            value => {
                return Err(StoreError::InvalidData(format!(
                    "未知 job result outcome：{value}"
                )))
            }
        };
        visit(JobResult {
            binding: decode(&binding)?,
            outcome,
            used_skills: decode(&skills)?,
            result_seq: seq(result_seq)?,
            terminal_exit,
        });
    }
    Ok(())
}

/// One stored job result classification: (job, result_seq, acceptance is `applied`, raw `mismatch_json`).
type StoredResultAcceptance = (JobRef, Seq, bool, Option<String>);
type VisitResultAcceptance<'a> = dyn FnMut(JobRef, Seq, bool, Option<&str>) + 'a;

/// Stored result classifications for a claim, in result order. The raw text is returned
/// undecoded so a #1302 audit (M5 §7.5) can still count a row whose mismatch text does not decode.
pub fn load_job_result_acceptances(
    connection: &Connection,
    claim: &ClaimId,
) -> Result<Vec<StoredResultAcceptance>, StoreError> {
    let mut results = Vec::new();
    visit_job_result_acceptances(connection, claim, &mut |job, seq, applied, mismatch| {
        results.push((job, seq, applied, mismatch.map(str::to_owned)));
    })?;
    Ok(results)
}

/// 依 load_job_result_acceptances 的順序逐列讀取原文，包含無法解析的 JSON。
/// 若後續列有誤，呼叫端須捨棄本次結果。
pub fn visit_job_result_acceptances(
    connection: &Connection,
    claim: &ClaimId,
    visit: &mut VisitResultAcceptance<'_>,
) -> Result<(), StoreError> {
    let mut statement = connection.prepare(
        "SELECT r.job_id, r.attempt, r.result_seq, r.acceptance, r.mismatch_json
         FROM job_results r JOIN jobs j ON j.job_id = r.job_id AND j.attempt = r.attempt
         WHERE j.claim_id = ?1 ORDER BY r.result_seq, r.job_id, r.attempt",
    )?;
    let mut rows = statement.query([claim.as_ref()])?;
    while let Some(row) = rows.next()? {
        let job: String = row.get(0)?;
        let attempt = row.get(1)?;
        let result_seq = row.get(2)?;
        let acceptance = text_column(row, 3)?;
        let mismatch = optional_text_column(row, 4)?;
        let applied = match acceptance.as_ref() {
            "applied" => true,
            "history_only" => false,
            value => {
                return Err(StoreError::InvalidData(format!(
                    "未知 job result acceptance：{value}"
                )))
            }
        };
        visit(
            JobRef {
                job: JobId::from(job),
                attempt,
            },
            seq(result_seq)?,
            applied,
            mismatch.as_deref(),
        );
    }
    Ok(())
}

pub fn load_budgets(connection: &Connection, claim: &ClaimId) -> Result<Vec<Budget>, StoreError> {
    let mut statement = connection.prepare_cached(
        "SELECT budget_id, scope, claim_id, preparation_id, round_no, provider, limit_units FROM budgets WHERE claim_id = ?1 OR scope = 'api' ORDER BY budget_id",
    )?;
    let rows = statement.query_and_then([claim.as_ref()], budget_row)?;
    rows.collect()
}

fn budget_row(row: &Row<'_>) -> Result<Budget, StoreError> {
    let id: String = row.get(0)?;
    let scope_name = text_column(row, 1)?;
    let claim: Option<String> = row.get(2)?;
    let preparation: Option<String> = row.get(3)?;
    let round = row.get(4)?;
    let provider = row.get(5)?;
    let limit: i64 = row.get(6)?;
    let scope: BudgetScope = decode_quoted(&scope_name)?;
    let owner = match scope_name.as_ref() {
        "preparation" => BudgetOwner::Preparation(thala_domain::ids::PreparationId::from(
            required(preparation, "preparation owner")?,
        )),
        "claim" => BudgetOwner::Claim(ClaimId::from(required(claim, "claim owner")?)),
        "round" => BudgetOwner::Round {
            claim: ClaimId::from(required(claim, "round claim owner")?),
            round: required(round, "round owner number")?,
        },
        "api" => BudgetOwner::Api {
            provider: required(provider, "api provider")?,
        },
        value => {
            return Err(StoreError::InvalidData(format!(
                "未知 budget scope：{value}"
            )))
        }
    };
    Budget::new(
        BudgetId::from(id),
        scope,
        owner,
        Units(
            u64::try_from(limit)
                .map_err(|_| StoreError::InvalidData("budget limit 為負值".into()))?,
        ),
    )
    .map_err(|error| StoreError::InvalidData(error.to_string()))
}

pub fn load_ledger(
    connection: &Connection,
    claim: &ClaimId,
) -> Result<Vec<LedgerEntry>, StoreError> {
    read_ledger(connection, claim, None)
}

/// 保留這筆 reservation 的紀錄。其他列仍須逐欄檢查，不能因為不使用而略過損壞的帳本。
pub(crate) fn load_reservation_ledger(
    connection: &Connection,
    claim: &ClaimId,
    reservation: &ReservationId,
) -> Result<Vec<LedgerEntry>, StoreError> {
    read_ledger(connection, claim, Some(reservation))
}

fn read_ledger(
    connection: &Connection,
    claim: &ClaimId,
    only: Option<&ReservationId>,
) -> Result<Vec<LedgerEntry>, StoreError> {
    let mut entries = Vec::new();
    visit_ledger(connection, claim, only, &mut |entry| {
        entries.push(entry.into())
    })?;
    Ok(entries)
}

pub(crate) fn visit_ledger(
    connection: &Connection,
    claim: &ClaimId,
    only: Option<&ReservationId>,
    visit: &mut dyn FnMut(LedgerEntryRef<'_>),
) -> Result<(), StoreError> {
    // §13.5 第 10 列（m5-owner-23）：v6 起 UNION budget_holds（同 claim 條件、同排序；hold 列的 job 欄為 NULL）；
    // 既有 job 類列的讀出結果逐列不變。schema < 6 沒有 budget_holds，沿用原查詢。
    let has_holds: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM main.sqlite_master WHERE type = 'table' AND name = 'budget_holds')",
        [],
        |row| row.get(0),
    )?;
    let mut statement = if has_holds {
        connection.prepare_cached(
            "SELECT entry_id, budget_id, reservation_id, kind, amount, job_id, attempt, settlement_key, seq FROM (
               SELECT l.entry_id, l.budget_id, l.reservation_id, l.kind, l.amount, l.job_id, l.attempt, l.settlement_key, l.seq
               FROM budget_ledger l JOIN budgets b ON b.budget_id = l.budget_id WHERE b.claim_id = ?1 OR b.scope = 'api'
               UNION ALL
               SELECT h.entry_id, h.budget_id, h.reservation_id, h.kind, h.amount, NULL, NULL, h.settlement_key, h.seq
               FROM budget_holds h JOIN budgets b ON b.budget_id = h.budget_id WHERE b.claim_id = ?1 OR b.scope = 'api')
             ORDER BY seq, entry_id",
        )?
    } else {
        connection.prepare_cached(
            "SELECT l.entry_id, l.budget_id, l.reservation_id, l.kind, l.amount, l.job_id, l.attempt, l.settlement_key, l.seq FROM budget_ledger l JOIN budgets b ON b.budget_id = l.budget_id WHERE b.claim_id = ?1 OR b.scope = 'api' ORDER BY l.seq, l.entry_id",
        )?
    };
    let mut rows = statement.query([claim.as_ref()])?;
    while let Some(row) = rows.next()? {
        let entry = text_column(row, 0)?;
        let budget = text_column(row, 1)?;
        let reservation = text_column(row, 2)?;
        let kind = text_column(row, 3)?;
        let amount: i64 = row.get(4)?;
        let job = optional_text_column(row, 5)?;
        let attempt = row.get(6)?;
        let key = optional_text_column(row, 7)?;
        let sequence = row.get(8)?;
        // 直接由同一個 serde 列舉讀取名稱。有 JSON 跳脫或未知名稱時保留原解碼與錯誤。
        let name = serde::de::value::BorrowedStrDeserializer::<serde::de::value::Error>::new(&kind);
        let kind = serde::Deserialize::deserialize(name).or_else(|_| decode_quoted(&kind))?;
        let amount = Units(
            u64::try_from(amount)
                .map_err(|_| StoreError::InvalidData("ledger amount 為負值".into()))?,
        );
        let job = match (job.as_deref(), attempt) {
            (Some(job), Some(attempt)) => Some((job, attempt)),
            (None, None) => None,
            _ => {
                return Err(StoreError::InvalidData(
                    "ledger job reference 不完整".into(),
                ))
            }
        };
        let seq = seq(sequence)?;
        if only.is_some_and(|wanted| wanted.0 != reservation) {
            continue;
        }
        visit(LedgerEntryRef {
            id: &entry,
            budget: &budget,
            reservation: &reservation,
            kind,
            amount,
            job,
            settlement_key: key.as_deref(),
            seq,
        });
    }
    Ok(())
}

pub fn load_claim_facts(connection: &Connection, id: &ClaimId) -> Result<ClaimFacts, StoreError> {
    let transaction = connection.unchecked_transaction()?;
    let facts = load_claim_facts_in_transaction(&transaction, id)?;
    transaction.commit()?;
    Ok(facts)
}

/// Read the Core projection, its watermark and the comparison facts in one fixture snapshot.
/// A live Core comparison also supplies its runtime id and quota TTL. Its persisted
/// derivation time is reused so expiration cannot change the oracle between reads.
/// Production dependencies do not enable `fixtures`.
#[cfg(feature = "fixtures")]
pub fn load_claim_facts_with_derived_view_for_fixture(
    connection: &Connection,
    id: &ClaimId,
    runtime: Option<(&str, u64)>,
) -> Result<(Seq, Option<DerivedViewRecord>, ClaimFacts), StoreError> {
    let transaction = connection.unchecked_transaction()?;
    let watermark: u64 = transaction.query_row(
        "SELECT next - 1 FROM sequence WHERE name = 'facts'",
        [],
        |row| row.get(0),
    )?;
    let view = load_derived_view(&transaction, id)?;
    let facts = match runtime {
        Some((instance, quota_ttl)) => {
            if instance.is_empty() {
                return Err(StoreError::InvalidData(
                    "current runtime instance 不可為空".into(),
                ));
            }
            load_claim_facts_with_runtime_and_quota_ttl_in_transaction(
                &transaction,
                id,
                instance,
                view.as_ref().map_or(0, |view| view.derived_unix),
                quota_ttl,
            )?
        }
        None => load_claim_facts_in_transaction(&transaction, id)?,
    };
    transaction.commit()?;
    Ok((Seq(watermark), view, facts))
}

/// Load claim facts with the daemon-owned runtime facts required by M3 reconciliation.
pub fn load_claim_facts_with_runtime(
    connection: &Connection,
    id: &ClaimId,
    instance: &str,
    now_unix: u64,
) -> Result<ClaimFacts, StoreError> {
    load_claim_facts_with_runtime_and_quota_ttl(connection, id, instance, now_unix, 21_600)
}

/// Load runtime facts using the configured weekly observation TTL (WP7).
pub fn load_claim_facts_with_runtime_and_quota_ttl(
    connection: &Connection,
    id: &ClaimId,
    instance: &str,
    now_unix: u64,
    weekly_quota_ttl_secs: u64,
) -> Result<ClaimFacts, StoreError> {
    if instance.is_empty() {
        return Err(StoreError::InvalidData(
            "current runtime instance 不可為空".into(),
        ));
    }
    let transaction = connection.unchecked_transaction()?;
    let facts = load_claim_facts_with_runtime_and_quota_ttl_in_transaction(
        &transaction,
        id,
        instance,
        now_unix,
        weekly_quota_ttl_secs,
    )?;
    transaction.commit()?;
    Ok(facts)
}

/// Load runtime-aware facts within a caller-owned transaction so a writer can validate and
/// persist a transition against one SQLite snapshot.
pub(crate) fn load_claim_facts_with_runtime_in_transaction(
    connection: &Connection,
    id: &ClaimId,
    instance: &str,
    now_unix: u64,
) -> Result<ClaimFacts, StoreError> {
    load_claim_facts_with_runtime_and_quota_ttl_in_transaction(
        connection, id, instance, now_unix, 21_600,
    )
}

fn load_claim_facts_with_runtime_and_quota_ttl_in_transaction(
    connection: &Connection,
    id: &ClaimId,
    instance: &str,
    now_unix: u64,
    weekly_quota_ttl_secs: u64,
) -> Result<ClaimFacts, StoreError> {
    if instance.is_empty() {
        return Err(StoreError::InvalidData(
            "current runtime instance 不可為空".into(),
        ));
    }
    let mut quotas = Ok(BTreeMap::new());
    let mut facts = load_claim_with_children(connection, id, ClaimRead::Runtime(&mut quotas))?;
    facts.current_runtime_instance_id = instance.to_owned();
    facts.exited_process_trees = load_process_tree_exits(connection, id)?
        .into_keys()
        .collect();
    facts.launch_pending_jobs = load_launch_pending_jobs(connection, id)?;
    facts.adopted_skill_list = facts
        .plan
        .as_ref()
        .map(|plan| &plan.skill_list_digest)
        .map(|digest| load_skill_list_by_digest(connection, digest))
        .transpose()?
        .flatten();

    let usage = load_slot_usage(connection)?;
    let own_pending = facts
        .jobs
        .iter()
        .filter(|job| job.current && job.state == JobState::Ready);
    let own_count = u32::try_from(own_pending.clone().count())
        .map_err(|_| StoreError::InvalidData("current Ready job count 超出 u32 範圍".into()))?;
    facts.resources.running_jobs_global = usage
        .pending_ready_global
        .saturating_sub(own_count)
        .saturating_add(usage.launched_global);
    let mut per_subscription = usage.launched_per_subscription;
    for (harness, pending) in &usage.pending_ready_per_subscription {
        let own_count = own_pending
            .clone()
            .filter(|job| job.agent_model.harness == *harness)
            .count() as u32;
        let count = per_subscription.entry(harness.clone()).or_default();
        *count = count.saturating_add(pending.saturating_sub(own_count));
    }
    facts.resources.running_jobs_per_subscription = per_subscription;
    let discoveries = load_runtime_discoveries(connection, Some(now_unix))?;
    facts.resources.subscriptions =
        runtime_subscriptions(quotas?, &discoveries, now_unix, weekly_quota_ttl_secs);
    // pi discovery remains visible to monitor/capability consumers, but cannot authorize
    // a paid dispatch through M1's alternative-subscription branch.
    facts
        .resources
        .subscriptions
        .retain(|availability| availability.agent_model.harness != "pi");
    Ok(facts)
}

/// Count pending dispatches, uncollected processes, and worktree use in one SQLite snapshot.
pub fn load_slot_usage(connection: &Connection) -> Result<SlotUsage, StoreError> {
    let (pending_ready_global, pending_ready_per_subscription) =
        count_job_groups(connection, JobGroup::CurrentReady)?;
    let (launched_global, launched_per_subscription) =
        count_job_groups(connection, JobGroup::UncollectedLaunched)?;
    let reserved_worktrees: i64 = connection.query_row(
        "SELECT count(*) FROM jobs j
         WHERE j.state = 'ready' AND j.is_current = 1 AND j.persona IN ('builder','reviewer')
           AND NOT EXISTS (
             SELECT 1 FROM worktrees w JOIN worktree_events e ON e.worktree_id = w.worktree_id
             WHERE w.job_id = j.job_id AND w.attempt = j.attempt AND e.kind = 'created'
           )",
        [],
        |row| row.get(0),
    )?;
    Ok(SlotUsage {
        pending_ready_global,
        pending_ready_per_provider: provider_counts(&pending_ready_per_subscription),
        pending_ready_per_subscription,
        launched_global,
        launched_per_provider: provider_counts(&launched_per_subscription),
        launched_per_subscription,
        live_worktrees: count_live_worktrees(connection)?,
        reserved_worktrees: checked_count(reserved_worktrees, "reserved worktree")?,
    })
}

/// 已建立且尚未刪除的 worktree 數，包含所有 claim。
pub fn count_live_worktrees(connection: &Connection) -> Result<u32, StoreError> {
    let count: i64 = connection.query_row(
        "SELECT count(*) FROM worktrees w
         WHERE w.deleted_seq IS NULL AND EXISTS (
           SELECT 1 FROM worktree_events e WHERE e.worktree_id = w.worktree_id AND e.kind = 'created'
         )",
        [],
        |row| row.get(0),
    )?;
    checked_count(count, "live worktree")
}

/// Recount providers in the dispatch transaction using the daemon's verified model mapping.
/// An unresolved active pi job fails closed instead of silently disappearing from the count.
pub(crate) fn load_slot_usage_with_providers(
    connection: &Connection,
    provider_of_model: &BTreeMap<AgentModel, thala_domain::measurement::ProviderClassKind>,
) -> Result<Option<SlotUsage>, StoreError> {
    let mut usage = load_slot_usage(connection)?;
    usage.pending_ready_per_provider.clear();
    usage.launched_per_provider.clear();
    let mut statement = connection.prepare_cached(
        "SELECT agent_harness, agent_model, state, count(*) FROM jobs
         WHERE (state = 'ready' AND is_current = 1)
            OR (state = 'launched' AND terminal_collected = 0)
         GROUP BY agent_harness, agent_model, state",
    )?;
    let rows = statement.query_map([], |row| {
        Ok((
            AgentModel {
                harness: row.get(0)?,
                model: row.get(1)?,
            },
            row.get::<_, String>(2)?,
            row.get::<_, i64>(3)?,
        ))
    })?;
    for row in rows {
        let (model, state, count) = row?;
        let Some(class) =
            thala_domain::measurement::ProviderClassKind::for_model(&model, provider_of_model)
        else {
            return Ok(None);
        };
        let provider = class.provider();
        if let Some(provider) = provider {
            let counts = if state == "ready" {
                &mut usage.pending_ready_per_provider
            } else {
                &mut usage.launched_per_provider
            };
            let entry = counts.entry(provider).or_default();
            *entry = entry.saturating_add(checked_count(count, "provider job")?);
        }
    }
    Ok(Some(usage))
}

/// §8.2 第 3 點（WP7）：store 端由 harness 對應 provider，與 `thala_domain::measurement::provider_of`
/// 的 claude／codex／copilot 分支一致。此為無 profile 的既有觀測；派工交易改走上方 model 對應計數。
pub(crate) fn store_provider_of_harness(
    harness: &str,
) -> Option<thala_domain::trial::ProviderKind> {
    use thala_domain::trial::ProviderKind;
    match harness {
        "claude" => Some(ProviderKind::Anthropic),
        "codex" => Some(ProviderKind::OpenAi),
        "copilot" => Some(ProviderKind::Copilot),
        _ => None,
    }
}

/// 由逐 harness 計數彙總為逐 provider 計數（不計入的 harness 略過）。
fn provider_counts(
    per_subscription: &BTreeMap<String, u32>,
) -> BTreeMap<thala_domain::trial::ProviderKind, u32> {
    let mut counts = BTreeMap::new();
    for (harness, count) in per_subscription {
        if let Some(provider) = store_provider_of_harness(harness) {
            let entry: &mut u32 = counts.entry(provider).or_insert(0);
            *entry = entry.saturating_add(*count);
        }
    }
    counts
}

enum JobGroup {
    CurrentReady,
    CurrentLaunched,
    UncollectedLaunched,
}

fn count_job_groups(
    connection: &Connection,
    group: JobGroup,
) -> Result<(u32, BTreeMap<String, u32>), StoreError> {
    // 目前的 ready 和 launched 共用陳述式，未收取的 launched 仍包含已被取代的 job。
    const CURRENT: &str = "SELECT agent_harness, count(*) FROM jobs WHERE state = ?1 AND is_current = 1 GROUP BY agent_harness";
    let (sql, state) = match group {
        JobGroup::CurrentReady => (CURRENT, "ready"),
        JobGroup::CurrentLaunched => (CURRENT, "launched"),
        JobGroup::UncollectedLaunched => (
            "SELECT agent_harness, count(*) FROM jobs WHERE state = ?1 AND terminal_collected = 0 GROUP BY agent_harness",
            "launched",
        ),
    };
    let mut statement = connection.prepare_cached(sql)?;
    let rows = statement.query_map([state], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
    })?;
    let running = matches!(group, JobGroup::CurrentLaunched);
    let mut total = 0u32;
    let mut by_subscription = BTreeMap::new();
    for row in rows {
        let (harness, count) = row?;
        let count = if running {
            u32::try_from(count)
                .map_err(|_| StoreError::InvalidData("running job count 超出 u32 範圍".into()))?
        } else {
            checked_count(count, "job")?
        };
        total = total.saturating_add(count);
        if running || harness != "local" {
            by_subscription.insert(harness, count);
        }
    }
    Ok((total, by_subscription))
}

/// Load the latest non-isolated discovery and quota observations without applying expiry. Core
/// uses the original failure deadlines to schedule the free re-inventory even after status has
/// projected an expired failure as unknown.
pub fn load_runtime_agent_observations(
    connection: &Connection,
) -> Result<(Vec<DiscoveryRecord>, Vec<SubscriptionAvailability>), StoreError> {
    let discoveries = load_runtime_discoveries(connection, None)?;
    let quotas = load_runtime_quotas(connection)?;
    Ok((
        discoveries.into_values().collect(),
        quotas.into_values().collect(),
    ))
}

fn runtime_subscriptions(
    quotas: RuntimeQuotas,
    discoveries: &BTreeMap<HarnessKind, DiscoveryRecord>,
    now_unix: u64,
    weekly_quota_ttl_secs: u64,
) -> Vec<SubscriptionAvailability> {
    fn key(row: &SubscriptionAvailability) -> (&str, &str, &str) {
        (
            &row.subscription,
            &row.agent_model.harness,
            &row.agent_model.model,
        )
    }
    let mut rows: Vec<_> = quotas.into_values().collect();
    let stored = rows.len();
    for discovery in discoveries.values() {
        let harness = harness_name(discovery.harness);
        // 每個工具只有一筆探索結果，先依借用的模型名稱去重，不複製查找鍵。
        let mut seen = BTreeSet::new();
        for model in &discovery.available_models {
            let wanted = (harness, harness, model.as_str());
            if seen.insert(model.as_str())
                && rows[..stored]
                    .binary_search_by(|row| key(row).cmp(&wanted))
                    .is_err()
            {
                rows.push(availability_inputs(discovery, harness, model, None));
            }
        }
    }
    // 既有額度按訂閱與模型排序，新增項目後才須重新排列。
    if rows.len() != stored {
        rows.sort_unstable_by(|a, b| key(a).cmp(&key(b)));
    }
    thala_domain::resource::share_subscription_quota(&mut rows);
    for row in &mut rows {
        // Weekly and five-hour quota observations have independent clocks. A shared
        // legacy valid_until value must not erase a still-current window. Preserve the
        // legacy expiry behavior only for the independent rate-limit observation.
        let legacy_valid_until = row.valid_until_unix;
        let has_window_observations =
            row.weekly_observed_unix.is_some() || row.five_hour_observed_unix.is_some();
        // 只有探索結果、沒有額度時，合併空時窗再恢復舊期限會得到相同的值。
        if has_window_observations || row.weekly_remaining_pct.is_some() || row.five_hour_exhausted
        {
            *row = merge_quota_windows(row, &[], now_unix, weekly_quota_ttl_secs);
            if !has_window_observations
                && row.weekly_remaining_pct.is_none()
                && !row.five_hour_exhausted
            {
                row.valid_until_unix = legacy_valid_until;
            }
        }
        if legacy_valid_until.is_some_and(|expires_at| now_unix >= expires_at) {
            row.rate_limited_retry_after_secs = None;
        }
        if let Some(record) = discoveries
            .values()
            .find(|record| harness_name(record.harness) == row.subscription)
        {
            row.cli_present = record.cli_present;
            row.credential_ok =
                record.cli_present && record.login != thala_domain::agent::LoginState::LoggedOut;
        }
    }
    rows
}

pub(crate) fn harness_name(harness: HarnessKind) -> &'static str {
    match harness {
        HarnessKind::Codex => "codex",
        HarnessKind::Claude => "claude",
        HarnessKind::Agy => "agy",
        HarnessKind::Pi => "pi",
        HarnessKind::Copilot => "copilot",
    }
}

fn checked_count(value: i64, name: &str) -> Result<u32, StoreError> {
    u32::try_from(value).map_err(|_| StoreError::InvalidData(format!("{name} 數量超出 u32 範圍")))
}

fn load_launch_pending_jobs(
    connection: &Connection,
    claim: &ClaimId,
) -> Result<BTreeSet<JobRef>, StoreError> {
    let mut statement = connection.prepare(
        "SELECT job_id, attempt FROM jobs
         WHERE claim_id = ?1 AND state = 'ready' AND launch_pending_seq IS NOT NULL
         ORDER BY job_id, attempt",
    )?;
    let rows = statement.query_map([claim.as_ref()], |row| {
        Ok(JobRef {
            job: JobId::from(row.get::<_, String>(0)?),
            attempt: row.get(1)?,
        })
    })?;
    rows.collect::<Result<BTreeSet<_>, _>>()
        .map_err(StoreError::from)
}

/// Return validated daemon exit records for a claim.
pub fn load_process_tree_exits(
    connection: &Connection,
    claim: &ClaimId,
) -> Result<BTreeMap<JobRef, String>, StoreError> {
    let mut statement = connection.prepare(
        "SELECT e.job_id, e.attempt, e.runtime_instance_id, e.origin, e.reason,
                j.state, j.runtime_instance_id
         FROM process_tree_exits e
         LEFT JOIN jobs j ON j.job_id = e.job_id AND j.attempt = e.attempt
         WHERE j.claim_id = ?1 ORDER BY e.job_id, e.attempt",
    )?;
    let rows = statement.query_map([claim.as_ref()], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, u32>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, String>(3)?,
            row.get::<_, String>(4)?,
            row.get::<_, Option<String>>(5)?,
            row.get::<_, Option<String>>(6)?,
        ))
    })?;
    let mut exits = BTreeMap::new();
    for row in rows {
        let (job, attempt, instance, origin, reason, state, job_instance) = row?;
        if origin != "daemon"
            || !matches!(reason.as_str(), "tree_exited" | "runtime_instance_changed")
            || !matches!(state.as_deref(), Some("launched" | "terminal"))
            || job_instance.as_deref() != Some(instance.as_str())
        {
            return Err(StoreError::InvalidData(format!(
                "process tree exit 與已 launch job 不一致：{job}@{attempt}"
            )));
        }
        exits.insert(
            JobRef {
                job: JobId::from(job),
                attempt,
            },
            reason,
        );
    }
    Ok(exits)
}

/// Current runtime instance, if daemon startup has recorded one.
pub fn load_runtime_instance(
    connection: &Connection,
) -> Result<Option<RuntimeInstanceRecord>, StoreError> {
    let row = connection
        .query_row(
            "SELECT runtime_instance_id, source, epoch, created_unix
             FROM runtime_instances ORDER BY created_seq DESC LIMIT 1",
            [],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, i64>(3)?,
                ))
            },
        )
        .optional()?;
    row.map(|(runtime_instance_id, source, epoch, created_unix)| {
        Ok(RuntimeInstanceRecord {
            runtime_instance_id,
            source: decode_quoted(&source)?,
            epoch,
            created_unix: u64::try_from(created_unix)
                .map_err(|_| StoreError::InvalidData("runtime instance 時間為負值".into()))?,
        })
    })
    .transpose()
}

/// Every recorded runtime instance with its creation sequence, oldest first. Each row after the
/// first marks a C8 runtime instance change; Core or daemon restarts that keep the instance add
/// no row.
pub fn load_runtime_instances(
    connection: &Connection,
) -> Result<Vec<(RuntimeInstanceRecord, Seq)>, StoreError> {
    let mut instances = Vec::new();
    visit_runtime_instances(connection, &mut |id, source, epoch, created_unix, seq| {
        instances.push((
            RuntimeInstanceRecord {
                runtime_instance_id: id.to_owned(),
                source,
                epoch: epoch.to_owned(),
                created_unix,
            },
            seq,
        ));
    })?;
    Ok(instances)
}

/// 依建立順序交付相鄰的 runtime instance。後一筆必須晚於安裝，前一筆可以跨過安裝點。
pub fn visit_runtime_restarts(
    connection: &Connection,
    installed_seq: Seq,
    visit: &mut dyn FnMut(&str, &str),
) -> Result<(), StoreError> {
    let mut previous: Option<String> = None;
    visit_runtime_instances(connection, &mut |id, _, _, _, seq| {
        if let Some(before) = &mut previous {
            if seq > installed_seq {
                visit(before.as_str(), id);
            }
            id.clone_into(before);
        } else {
            previous = Some(id.to_owned());
        }
    })
}

fn visit_runtime_instances(
    connection: &Connection,
    visit: &mut dyn FnMut(&str, RuntimeInstanceSource, &str, u64, Seq),
) -> Result<(), StoreError> {
    let mut statement = connection.prepare(
        "SELECT runtime_instance_id, source, epoch, created_unix, created_seq
         FROM runtime_instances ORDER BY created_seq, runtime_instance_id",
    )?;
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        // 即使呼叫端只用識別碼，仍按原順序核對五個欄位及其內容。
        let id = text_column(row, 0)?;
        let source = text_column(row, 1)?;
        let epoch = text_column(row, 2)?;
        let created_unix: i64 = row.get(3)?;
        let created_seq = row.get(4)?;
        visit(
            &id,
            decode_quoted(&source)?,
            &epoch,
            u64::try_from(created_unix)
                .map_err(|_| StoreError::InvalidData("runtime instance 時間為負值".into()))?,
            seq(created_seq)?,
        );
    }
    Ok(())
}

/// Load Core's persisted monitor projection for one claim.
pub fn load_derived_view(
    connection: &Connection,
    claim: &ClaimId,
) -> Result<Option<DerivedViewRecord>, StoreError> {
    let mut statement = connection.prepare_cached(
        "SELECT facts_seq, view_json, derived_unix FROM derived_views WHERE claim_id = ?1",
    )?;
    let mut rows = statement.query([claim.as_ref()])?;
    rows.next()?
        .map(|row| derived_view_from_row(row, claim.as_ref()))
        .transpose()
}

fn derived_view_from_row(row: &Row<'_>, claim: &str) -> Result<DerivedViewRecord, StoreError> {
    let facts_seq: i64 = row.get(0)?;
    let json = text_column(row, 1)?;
    let derived_unix: i64 = row.get(2)?;
    // 與監控連線共用位元組解碼器，避免為同一組回覆型別再產生字串版。
    let view: DerivedViewRecord = serde_json::from_slice(json.as_bytes())?;
    if view.claim.as_ref() != claim || view.facts_seq != seq(facts_seq)? {
        return Err(StoreError::InvalidData(
            "derived view 欄位與持久化索引不一致".into(),
        ));
    }
    let derived_unix = u64::try_from(derived_unix)
        .map_err(|_| StoreError::InvalidData("derived view 時間為負值".into()))?;
    if view.derived_unix != derived_unix {
        return Err(StoreError::InvalidData(
            "derived view 時間與持久化索引不一致".into(),
        ));
    }
    Ok(view)
}

/// Load all Core-persisted monitor projections in stable claim order.
pub fn load_derived_views(connection: &Connection) -> Result<Vec<DerivedViewRecord>, StoreError> {
    let mut statement = connection.prepare(
        "SELECT facts_seq, view_json, derived_unix, claim_id FROM derived_views ORDER BY claim_id",
    )?;
    let rows = statement.query_and_then([], |row| {
        derived_view_from_row(row, &row.get::<_, String>(3)?)
    })?;
    rows.collect()
}

/// Replay persisted notifications from a cursor, reporting retention gaps explicitly.
pub fn events_after(
    connection: &Connection,
    after: MonitorCursor,
    limit: u32,
) -> Result<(Vec<NotificationRecord>, MonitorCursor), MonitorError> {
    read_events_after(connection, after, limit, None)
}

/// 在同一個讀取交易內依序檢查每筆通知。第一筆放不下時即停止，游標停在已收取的最後一筆。
pub fn events_after_while(
    connection: &Connection,
    after: MonitorCursor,
    limit: u32,
    mut accept: impl FnMut(&NotificationRecord) -> Result<bool, MonitorError>,
) -> Result<(Vec<NotificationRecord>, MonitorCursor), MonitorError> {
    read_events_after(connection, after, limit, Some(&mut accept))
}

type AcceptEvent<'a> = dyn FnMut(&NotificationRecord) -> Result<bool, MonitorError> + 'a;

fn read_events_after(
    connection: &Connection,
    after: MonitorCursor,
    limit: u32,
    mut accept: Option<&mut AcceptEvent<'_>>,
) -> Result<(Vec<NotificationRecord>, MonitorCursor), MonitorError> {
    let oldest = connection
        .query_row(
            "SELECT min(notification_seq) FROM notifications",
            [],
            |row| row.get::<_, Option<i64>>(0),
        )
        .map_err(|_| MonitorError::Malformed)?;
    let high_water: i64 = connection
        .query_row(
            "SELECT coalesce((SELECT seq FROM sqlite_sequence WHERE name = 'notifications'), 0)",
            [],
            |row| row.get(0),
        )
        .map_err(|_| MonitorError::Malformed)?;
    if after.0 > high_water {
        return Err(MonitorError::CursorExpired {
            oldest: MonitorCursor(oldest.unwrap_or_else(|| high_water.saturating_add(1))),
        });
    }
    if let Some(oldest) = oldest {
        if after.0 < oldest.saturating_sub(1) {
            return Err(MonitorError::CursorExpired {
                oldest: MonitorCursor(oldest),
            });
        }
    } else {
        let newer_exists: bool = connection
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM notifications WHERE notification_seq > ?1)",
                [after.0],
                |row| row.get(0),
            )
            .map_err(|_| MonitorError::Malformed)?;
        if after.0 < high_water && !newer_exists {
            return Err(MonitorError::CursorExpired {
                oldest: MonitorCursor(high_water.saturating_add(1)),
            });
        }
    }

    // 收取交易只寫一筆 job_results，並在同一交易寫入通知；通知仍是提示，並非 authority。
    let mut statement = connection
        .prepare(
            "SELECT n.notification_seq, n.event_id, n.claim_id, n.kind, n.cursor_seq, n.created_at_core,
                    r.job_id, r.attempt
             FROM notifications n
             LEFT JOIN job_results r ON r.rowid = (
                 SELECT jr.rowid FROM job_results jr
                 JOIN jobs j ON j.job_id = jr.job_id AND j.attempt = jr.attempt
                 WHERE n.kind = 'job_terminal_collected' AND j.claim_id = n.claim_id
                   AND jr.result_seq <= n.cursor_seq
                 ORDER BY jr.result_seq DESC LIMIT 1
             )
             WHERE n.notification_seq > ?1
             ORDER BY n.notification_seq LIMIT ?2",
        )
        .map_err(|_| MonitorError::Malformed)?;
    let rows = statement
        .query_map(params![after.0, i64::from(limit)], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, Option<String>>(1)?,
                row.get::<_, Option<String>>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, i64>(4)?,
                row.get::<_, Option<i64>>(5)?,
                row.get::<_, Option<String>>(6)?,
                row.get::<_, Option<u32>>(7)?,
            ))
        })
        .map_err(|_| MonitorError::Malformed)?;
    let mut events = Vec::new();
    for row in rows {
        let (cursor, event_id, claim, kind, facts_seq, created_at_core, job_id, attempt) =
            row.map_err(|_| MonitorError::Malformed)?;
        let kind: NotificationKind = serde_json::from_value(serde_json::Value::String(kind))
            .map_err(|_| MonitorError::Malformed)?;
        let cursor = MonitorCursor(cursor);
        let claim = claim.map(ClaimId::from);
        let facts_seq = seq(facts_seq).map_err(|_| MonitorError::Malformed)?;
        let event_id = event_id.unwrap_or_else(|| {
            thala_domain::projection::notification_event_id(
                kind,
                claim.clone(),
                facts_seq,
                0,
                MonitorCursor(cursor.0.saturating_sub(1)),
            )
        });
        let created_at_core = created_at_core
            .map(|value| u64::try_from(value).map_err(|_| MonitorError::Malformed))
            .transpose()?;
        let event = NotificationRecord {
            cursor,
            event_id,
            claim,
            kind,
            facts_seq,
            created_at_core,
            job: job_id.zip(attempt).map(|(job, attempt)| JobRef {
                job: JobId::from(job),
                attempt,
            }),
        };
        if let Some(accept) = accept.as_mut() {
            if !accept(&event)? {
                break;
            }
            // 逐筆分頁在繼續讀取前會再驗證游標，即使 sqlite_sequence 異常落後也須一致。
            if cursor.0 > high_water && events.len() + 1 < limit as usize {
                return Err(MonitorError::CursorExpired {
                    oldest: MonitorCursor(oldest.unwrap_or_else(|| high_water.saturating_add(1))),
                });
            }
        }
        events.push(event);
    }
    let next = events.last().map_or(after, |event| event.cursor);
    Ok((events, next))
}

/// Load durable launch refusal details for status; notifications are not consulted.
pub fn load_launch_refusals(
    connection: &Connection,
    claim: &ClaimId,
) -> Result<Vec<(JobRef, Vec<LaunchRefusal>)>, StoreError> {
    let mut statement = connection.prepare_cached(
        "SELECT r.job_id, r.attempt, r.refusals_json
         FROM launch_refusals r JOIN jobs j USING(job_id, attempt)
         WHERE j.claim_id = ?1 ORDER BY r.observed_seq, r.job_id, r.attempt",
    )?;
    let rows = statement.query_map([claim.as_ref()], |row| {
        Ok((
            JobRef {
                job: JobId::from(row.get::<_, String>(0)?),
                attempt: row.get(1)?,
            },
            row.get::<_, String>(2)?,
        ))
    })?;
    rows.map(|row| {
        let (job, refusals) = row?;
        Ok((job, decode(&refusals)?))
    })
    .collect()
}

/// Load unprocessed answer requests in request order for Core's fresh-derivation pass.
pub fn load_pending_answer_requests(
    connection: &Connection,
    claim: &ClaimId,
) -> Result<Vec<(String, thala_domain::decision::AnswerRequest)>, StoreError> {
    let mut statement = connection.prepare_cached(
        "SELECT request_id, question_json, answer_json, origin FROM answer_requests
         WHERE claim_id = ?1 AND outcome IS NULL ORDER BY requested_seq, request_id",
    )?;
    let pending = statement.query_and_then([claim.as_ref()], |row| pending_answer(row, claim))?;
    pending.collect()
}

fn pending_answer(
    row: &Row<'_>,
    claim: &ClaimId,
) -> Result<(String, thala_domain::decision::AnswerRequest), StoreError> {
    let id = row.get(0)?;
    let question = text_column(row, 1)?;
    let answer = text_column(row, 2)?;
    let origin = row.get(3)?;
    let request = thala_domain::decision::AnswerRequest {
        claim: claim.clone(),
        // 與監控協定共用問題的 JSON 解碼，SQLite 仍先檢查文字欄位。
        question: serde_json::from_slice(question.as_bytes())?,
        answer: decode(&answer)?,
        origin: serde_json::from_value(serde_json::Value::String(origin))?,
    };
    Ok((id, request))
}

/// 監控依 claim_id 升冪取得唯一的 view，略過損壞的 view 後順序不變。
/// 就地填入這批 view 的待答數和回答結果，避免另存一份 claim 索引。
pub fn load_status_answers(
    connection: &Connection,
    statuses: &mut [ClaimStatusView],
) -> Result<(), StoreError> {
    fn find<'a>(
        group: &'a mut [ClaimStatusView],
        claim: &str,
    ) -> rusqlite::Result<&'a mut ClaimStatusView> {
        let index = group
            .binary_search_by(|view| view.claim.as_ref().cmp(claim))
            .map_err(|_| rusqlite::Error::QueryReturnedNoRows)?;
        Ok(&mut group[index])
    }

    // answer_requests 沒有 claim_id 索引。分批查詢並只綁定值，避免每個 claim 各掃兩次全表。
    for group in statuses.chunks_mut(512) {
        let keys = vec!["?"; group.len()].join(",");
        // 尚未回答的內容仍逐列驗證，只計數，不讓排序暫存整批問題與回答。
        let mut pending = connection.prepare_cached(&format!(
            "SELECT request_id, question_json, answer_json, origin, claim_id FROM answer_requests
             WHERE claim_id IN ({keys}) AND outcome IS NULL"
        ))?;
        let mut rows = pending.query(rusqlite::params_from_iter(
            group.iter().map(|view| view.claim.as_ref()),
        ))?;
        while let Some(row) = rows.next()? {
            let view = find(group, &text_column(row, 4)?)?;
            pending_answer(row, &view.claim)?;
            view.pending_answers = view
                .pending_answers
                .checked_add(1)
                .ok_or_else(|| StoreError::InvalidData("回答要求數量超出範圍".into()))?;
        }
        let mut processed = connection.prepare_cached(&format!(
            "SELECT claim_id, outcome FROM answer_requests
             WHERE claim_id IN ({keys}) AND outcome IS NOT NULL
             ORDER BY requested_seq DESC, request_id DESC"
        ))?;
        let mut rows = processed.query(rusqlite::params_from_iter(
            group.iter().map(|view| view.claim.as_ref()),
        ))?;
        while let Some(row) = rows.next()? {
            let view = find(group, &text_column(row, 0)?)?;
            view.recent_answer_outcomes.push(row.get(1)?);
        }
    }
    Ok(())
}

// 同一份 snapshot 可能有許多訂閱，原本每次 EXISTS 都要從頭讀取 job 結果。
// 只為本次查詢的模型保留鍵，避免記下不相關的歷史模型。
fn verified_models(
    connection: &Connection,
    subscriptions: &[SubscriptionAvailability],
) -> rusqlite::Result<Vec<bool>> {
    fn key(subscription: &SubscriptionAvailability) -> (&str, &str) {
        let model = &subscription.agent_model;
        (&model.harness, &model.model)
    }

    if subscriptions.is_empty() {
        return Ok(Vec::new());
    }
    if !connection.is_autocommit() && subscriptions.len() >= 8 {
        let mut pending = BTreeMap::<&str, BTreeSet<&str>>::new();
        let mut statement = connection.prepare_cached(
            "SELECT CASE WHEN json_valid(r.binding_json) THEN coalesce(
                     json_extract(r.binding_json, '$.resolved_agent_model.harness') = j.agent_harness
                     AND json_extract(r.binding_json, '$.resolved_agent_model.model') = j.agent_model, 0)
                   END, j.agent_harness, j.agent_model
             FROM job_results r LEFT JOIN jobs j
               ON j.job_id = r.job_id AND j.attempt = r.attempt
             WHERE r.acceptance = 'applied'",
        )?;
        let mut rows = statement.query([])?;
        loop {
            let Some(row) = rows.next()? else {
                if pending.is_empty() {
                    return Ok(vec![false; subscriptions.len()]);
                }
                return Ok(subscriptions
                    .iter()
                    .map(key)
                    .map(|(harness, model)| !pending[harness].contains(model))
                    .collect());
            };
            match row.get::<_, Option<bool>>(0)? {
                // EXISTS 在第一個符合的結果就會停下來。遇到不合法的 JSON 時，
                // 仍由原查詢決定是否需要讀到該筆，以及應回報的錯誤。
                None => break,
                Some(true) => {
                    // 可能沒有任何符合的 job 結果。找到第一筆時才整理待核對的模型。
                    if pending.is_empty() {
                        for (harness, model) in subscriptions.iter().map(key) {
                            pending.entry(harness).or_default().insert(model);
                        }
                    }
                    if let (Ok(harness), Ok(model)) =
                        (row.get_ref(1)?.as_str(), row.get_ref(2)?.as_str())
                    {
                        if let Some(models) = pending.get_mut(harness) {
                            models.remove(model);
                        }
                    }
                }
                Some(false) => {}
            }
        }
    }

    let mut statement = connection.prepare_cached(
        "SELECT EXISTS(
           SELECT 1 FROM jobs j JOIN job_results r
             ON r.job_id = j.job_id AND r.attempt = j.attempt
           WHERE j.agent_harness = ?1 AND j.agent_model = ?2
             AND r.acceptance = 'applied'
             AND json_extract(r.binding_json, '$.resolved_agent_model.harness') = j.agent_harness
             AND json_extract(r.binding_json, '$.resolved_agent_model.model') = j.agent_model
         )",
    )?;
    subscriptions
        .iter()
        .map(|s| statement.query_row(key(s), |row| row.get(0)))
        .collect()
}

/// Load the latest persisted runtime observations without running discovery.
pub fn load_runtime_status(
    connection: &Connection,
    now_unix: u64,
) -> Result<RuntimeStatusView, StoreError> {
    load_runtime_status_with_limit(connection, now_unix, usize::MAX).map(|(view, _)| view)
}

/// 監控回覆若僅重複的版本和模型名稱就已超過行長上限，略過模型與訂閱清單的組裝。
/// 第二個回傳值為 true 時，只供完成同一份 snapshot 的其餘檢查，不得送出這份檢視。
pub fn load_runtime_status_with_limit(
    connection: &Connection,
    now_unix: u64,
    max_json_line: usize,
) -> Result<(RuntimeStatusView, bool), StoreError> {
    let discoveries = load_runtime_discoveries(connection, Some(now_unix))?;
    let subscriptions = runtime_subscriptions(
        load_runtime_quotas(connection)?,
        &discoveries,
        now_unix,
        21_600,
    );
    // 每個訂閱的 discovery 都會列出該 harness 的所有模型。只算版本和模型的 UTF-8 與引號，
    // 跳脫字元、分隔符號和其他欄位只會再增加長度。未超過時仍由實際編碼判斷。
    let too_large = max_json_line != usize::MAX
        && discoveries.values().any(|record| {
            let count = subscriptions
                .iter()
                .filter(|row| row.subscription == harness_name(record.harness))
                .count();
            let version = record.version.as_ref().map_or(0, String::len);
            let bytes = record
                .available_models
                .iter()
                .fold(version, |total, model| {
                    total.saturating_add(model.len()).saturating_add(2)
                });
            bytes.saturating_mul(count) > max_json_line
        });
    let verified = verified_models(connection, &subscriptions)?;
    let (subscription_quotas, agents) = if too_large {
        // 繼續讀取其他狀態，略過不會送出的兩份模型清單。
        (Vec::new(), Vec::new())
    } else {
        let subscription_quotas =
            thala_domain::projection::subscription_quota_views(&subscriptions, now_unix);
        let agents = subscriptions
            .into_iter()
            .zip(verified)
            .map(|(availability, verified)| {
                let discovery = discoveries
                    .values()
                    .find(|record| harness_name(record.harness) == availability.subscription);
                let decision = decide_availability(&availability);
                let label = match &decision {
                    AvailabilityDecision::Available
                    | AvailabilityDecision::AvailableQuotaUnknown
                        if discovery.is_some_and(|record| {
                            record.login == thala_domain::agent::LoginState::Unknown
                        }) =>
                    {
                        "登入未知"
                    }
                    AvailabilityDecision::Available => "可用",
                    AvailabilityDecision::AvailableQuotaUnknown => "額度未知",
                    AvailabilityDecision::SkipToNext => "跳下一個訂閱",
                    AvailabilityDecision::TemporarilyUnavailable => "暫時不可用",
                    AvailabilityDecision::WaitingOnly { .. } => "只等待",
                    AvailabilityDecision::UnavailableDoctor => "不可用",
                };
                AgentStatusView {
                    agent_model: availability.agent_model,
                    subscription: availability.subscription,
                    decision,
                    label: label.to_owned(),
                    verified,
                    discovery: discovery.cloned(),
                    observed_unix: availability
                        .observed_unix
                        .or_else(|| discovery.map(|record| record.observed_unix)),
                }
            })
            .collect();
        (subscription_quotas, agents)
    };

    let scanned_unix = connection
        .query_row(
            "SELECT observed_unix FROM scan_freshness WHERE kind = 'skill_list'",
            [],
            |row| row.get::<_, i64>(0),
        )
        .optional()?
        .map(|value| {
            u64::try_from(value)
                .map_err(|_| StoreError::InvalidData("skill scan 時間為負值".into()))
        })
        .transpose()?;
    let skills = latest_skill_list(connection)?.map(|(_, list)| {
        let list_digest = list.list_digest();
        let mut valid = Vec::new();
        let mut invalid = Vec::new();
        for entry in list.entries {
            match entry.validation {
                SkillValidation::Valid => valid.push((entry.name, entry.digest)),
                SkillValidation::Invalid { reason } => invalid.push((entry.name, reason)),
            }
        }
        SkillStatusView {
            list_digest,
            valid,
            invalid,
            scanned_unix,
        }
    });
    let (active_claims_per_repo, active_jobs_per_repo) = load_repo_concurrency(connection)?;
    let status = RuntimeStatusView {
        runtime_instance_id: load_runtime_instance(connection)?
            .map(|instance| instance.runtime_instance_id),
        isolation: None,
        subscription_quotas,
        agents,
        skills,
        tick: None,
        init: None,
        gates: Vec::new(),
        release: None,
        refresh: Vec::new(),
        volumes: Vec::new(),
        api_budgets: Vec::new(),
        forge: None,
        active_claims_per_repo,
        active_jobs_per_repo,
        db_identity: load_volume_identity(connection)?.map(|(key, created)| {
            let digest =
                thala_domain::digest::Digest::of(&("thala-db-identity-v1", key.0, created))
                    .to_string();
            digest[..32].to_owned()
        }),
    };
    Ok((status, too_large))
}

type RepoCounts = BTreeMap<String, u32>;

/// M5 §8.4 第 3 點：每 repo 的 active 根 claim 數與 active job 數（launched 且未收取的 builder／reviewer job；
/// 子 claim 的 job 歸到根 claim）。唯讀，不改任何既有列。
fn load_repo_concurrency(connection: &Connection) -> Result<(RepoCounts, RepoCounts), StoreError> {
    let mut statement = connection.prepare(
        "SELECT c.repo, count(DISTINCT c.root_claim_id), count(*)
         FROM jobs j JOIN claims c ON c.claim_id = j.claim_id
         WHERE j.state = 'launched' AND j.terminal_collected = 0
           AND j.persona IN ('builder', 'reviewer')
         GROUP BY c.repo",
    )?;
    let rows = statement.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, i64>(1)?,
            row.get::<_, i64>(2)?,
        ))
    })?;
    let mut claims = BTreeMap::new();
    let mut jobs = BTreeMap::new();
    for row in rows {
        let (repo, claim_count, job_count) = row?;
        claims.insert(repo.clone(), checked_count(claim_count, "active claim")?);
        jobs.insert(repo, checked_count(job_count, "active job")?);
    }
    Ok((claims, jobs))
}

fn latest_skill_list(
    connection: &Connection,
) -> Result<Option<(Option<u64>, SkillListSnapshot)>, StoreError> {
    let id = connection
        .query_row(
            "SELECT snapshot_id FROM snapshots s WHERE kind = 'skill_list'
             AND NOT EXISTS (SELECT 1 FROM isolated_snapshots i WHERE i.snapshot_id = s.snapshot_id)
             ORDER BY observed_seq DESC, snapshot_id DESC LIMIT 1",
            [],
            |row| row.get::<_, String>(0),
        )
        .optional()?;
    id.map(|id| {
        let snapshot = load_snapshot(connection, &SnapshotId::from(id))?;
        match snapshot.body {
            // The M1 snapshot table stores a sequence, not a wall-clock scan time.
            SnapshotBody::SkillList(list) => Ok((None, list)),
            _ => Err(StoreError::InvalidData(
                "skill_list snapshot kind 與內容不一致".into(),
            )),
        }
    })
    .transpose()
}

/// Load database-backed doctor observations; live filesystem counters are supplied by daemon.
pub fn load_doctor_facts(connection: &Connection) -> Result<DoctorView, StoreError> {
    let candidate_refs = checked_count(
        connection.query_row(
            "SELECT count(*) FROM candidate_refs WHERE recycled_by IS NULL",
            [],
            |row| row.get(0),
        )?,
        "candidate reference",
    )?;
    let temporary_refs = checked_count(
        connection.query_row(
            "SELECT count(*) FROM worktrees WHERE deleted_seq IS NULL AND temp_ref IS NOT NULL",
            [],
            |row| row.get(0),
        )?,
        "temporary reference",
    )?;
    let isolated = {
        let mut statement = connection.prepare(
            "SELECT snapshot_id, reason FROM isolated_snapshots ORDER BY isolated_seq, snapshot_id",
        )?;
        let rows = statement.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        rows.collect::<Result<Vec<_>, _>>()?
    };
    let mut entries = Vec::new();
    entries.extend(isolated.into_iter().map(|(snapshot, reason)| DoctorEntry {
        kind: DoctorKind::SnapshotIsolated,
        claim: None,
        job: None,
        detail: format!("{snapshot}: {reason}"),
    }));
    Ok(DoctorView {
        orphan_worktrees: 0,
        residual_local_branches: 0,
        temporary_refs,
        candidate_refs,
        entries,
        volumes: Vec::new(),
        worktree_bytes: None,
        thala_refs: Vec::new(),
    })
}

/// Open claims are returned in creation order for Core's per-claim reconciliation.
pub fn load_open_claims(connection: &Connection) -> Result<Vec<Claim>, StoreError> {
    let mut statement = connection.prepare(&format!(
        "{SELECT_CLAIM} WHERE closure_kind IS NULL ORDER BY created_seq, claim_id"
    ))?;
    let rows = statement.query_and_then([], claim_from_row)?;
    rows.collect()
}

/// Launch candidates include only current Ready rows.
pub fn load_launchable_jobs(connection: &Connection) -> Result<Vec<Job>, StoreError> {
    load_jobs_by_state(connection, "state = 'ready' AND is_current = 1")
}

const UNCOLLECTED_LAUNCHED: &str = "state = 'launched' AND terminal_collected = 0";

/// Every uncollected launched row remains eligible for reattach/harvest, including closed claims.
pub fn load_uncollected_launched_jobs(connection: &Connection) -> Result<Vec<Job>, StoreError> {
    load_jobs_by_state(connection, UNCOLLECTED_LAUNCHED)
}

/// Core 核對取消條件時只需要 claim。仍須回讀每個 claim 的全部 job，包含已結案的 claim。
pub fn load_uncollected_launched_claims(
    connection: &Connection,
) -> Result<BTreeSet<ClaimId>, StoreError> {
    let claims = project_jobs_by_state(connection, UNCOLLECTED_LAUNCHED, |job| job.claim)?;
    Ok(claims.into_iter().collect())
}

/// Launched jobs for the daemon's rediscovery (m3-wp12b-r6-rulings (b)): every uncollected launched row, as
/// `load_uncollected_launched_jobs` returns it, plus each collected launched row that has no process-tree exit
/// row yet. Harvest moves a launched row to `terminal` with `terminal_collected = 1` and keeps its runtime
/// columns, so the daemon can still record the exit after Core has collected the job.
pub fn load_launched_jobs_without_exit(connection: &Connection) -> Result<Vec<Job>, StoreError> {
    load_jobs_by_state(
        connection,
        "(state = 'launched' AND terminal_collected = 0)
         OR (state = 'terminal' AND terminal_collected = 1 AND runtime_instance_id IS NOT NULL
             AND NOT EXISTS (
                SELECT 1 FROM process_tree_exits e
                WHERE e.job_id = jobs.job_id AND e.attempt = jobs.attempt))",
    )
}

/// Launched rows that still lack a process-tree exit row, whatever Core's collection state is
/// (m3-wp10 round 15). An uncollected launched row and a collected terminal row that keeps its runtime
/// columns both qualify. Unlike `load_launched_jobs_without_exit`, a launched row that already has its
/// exit row is excluded. The epoch gate uses this set, so a job harvested between two gate passes is
/// still waited for and gets its row.
pub fn load_launched_jobs_awaiting_exit(connection: &Connection) -> Result<Vec<Job>, StoreError> {
    load_jobs_by_state(
        connection,
        "((state = 'launched') OR (state = 'terminal' AND terminal_collected = 1))
         AND runtime_instance_id IS NOT NULL
         AND NOT EXISTS (
            SELECT 1 FROM process_tree_exits e
            WHERE e.job_id = jobs.job_id AND e.attempt = jobs.attempt)",
    )
}

fn load_jobs_by_state(connection: &Connection, predicate: &str) -> Result<Vec<Job>, StoreError> {
    project_jobs_by_state(connection, predicate, std::convert::identity)
}

fn project_jobs_by_state<T: Clone>(
    connection: &Connection,
    predicate: &str,
    project: fn(Job) -> T,
) -> Result<Vec<T>, StoreError> {
    let sql = format!(
        "SELECT job_id, attempt, claim_id FROM jobs WHERE {predicate}
         ORDER BY created_seq, job_id, attempt"
    );
    let mut statement = connection.prepare(&sql)?;
    let ordered = statement
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, u32>(1)?,
                row.get::<_, String>(2)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    drop(statement);
    // 按首次出現的順序回讀各 claim 的全部 job，仍會檢查未選中的歷史列。
    // 僅保留符合查詢的結果。等所有 claim 驗證完，才依原順序回報無法回讀的 job。
    let mut by_claim = BTreeMap::<&str, Vec<usize>>::new();
    for (index, (_, _, claim)) in ordered.iter().enumerate() {
        by_claim.entry(claim).or_default().push(index);
    }
    let mut found = vec![None; ordered.len()];
    let key = |&index: &usize| (ordered[index].0.as_str(), ordered[index].1);
    for (_, _, claim) in &ordered {
        let Some(mut positions) = by_claim.remove(claim.as_str()) else {
            continue;
        };
        // 每個 claim 只存一份位置清單。同一個 job 出現多次時，所有位置都留給最後讀到的列。
        positions.sort_unstable_by_key(key);
        visit_jobs(connection, &ClaimId::from(claim.clone()), &mut |job| {
            let target = (job.r#ref.job.as_ref(), job.r#ref.attempt);
            let start = positions.partition_point(|i| key(i) < target);
            let mut matches = positions[start..].iter().take_while(|i| key(i) == target);
            if let Some(&first) = matches.next() {
                for &index in matches {
                    found[index] = Some(project(job.clone()));
                }
                found[first] = Some(project(job));
            }
        })?;
        if by_claim.is_empty() {
            break;
        }
    }
    found
        .into_iter()
        .enumerate()
        .map(|(index, job)| {
            job.ok_or_else(|| {
                let (id, attempt, _) = &ordered[index];
                StoreError::InvalidData(format!("job {id}@{attempt} 無法回讀"))
            })
        })
        .collect()
}

pub(crate) fn load_claim_facts_in_transaction(
    connection: &Connection,
    id: &ClaimId,
) -> Result<ClaimFacts, StoreError> {
    load_claim_with_children(connection, id, ClaimRead::Stored(None))
}

/// 派工交易逐列試算帳本。第一次仍核對全部預留欄位，後續在原有位置重讀。
pub(crate) fn load_claim_facts_for_dispatch(
    connection: &Connection,
    id: &ClaimId,
    ledger: &mut dyn FnMut(LedgerEntryRef<'_>),
) -> Result<ClaimFacts, StoreError> {
    load_claim_with_children(connection, id, ClaimRead::Dispatch(ledger))
}

enum ClaimRead<'a> {
    Dispatch(&'a mut dyn FnMut(LedgerEntryRef<'_>)),
    Stored(Option<Vec<SubscriptionAvailability>>),
    Runtime(&'a mut Result<RuntimeQuotas, StoreError>),
}

fn load_claim_with_children(
    connection: &Connection,
    id: &ClaimId,
    source: ClaimRead<'_>,
) -> Result<ClaimFacts, StoreError> {
    let stored = !matches!(source, ClaimRead::Runtime(_));
    let mut facts = load_claim_base(connection, id, source)?;
    // §13.5 第 33 列：只有 Core 建立的子 claim（spawn 列）參與。
    if facts.child_spawns.is_empty() {
        return Ok(facts);
    }
    // 父子在同一筆交易內循序使用同一份訂閱。runtime 有自己的驗證、同序號排序與時效規則，
    // 所以父端採 runtime 時，子端仍由第一個未結案的子 claim 依原序載入訂閱。
    let mut subscriptions = stored.then(|| std::mem::take(&mut facts.resources.subscriptions));
    facts.child_outputs =
        m5::load_child_outputs(connection, &facts.child_spawns, &mut subscriptions)?;
    if stored {
        facts.resources.subscriptions = subscriptions.expect("載入子 claim 後必須保留父端訂閱");
    }
    Ok(facts)
}

/// Same as `load_claim_facts_in_transaction` without deriving `child_outputs`: child facts are
/// loaded one level deep only (§13.5 row 33), so a child load never recurses into its own spawns.
pub(crate) fn load_claim_facts_without_child_outputs(
    connection: &Connection,
    id: &ClaimId,
) -> Result<ClaimFacts, StoreError> {
    load_claim_base(connection, id, ClaimRead::Stored(None))
}

fn load_claim_base(
    connection: &Connection,
    id: &ClaimId,
    mut source: ClaimRead<'_>,
) -> Result<ClaimFacts, StoreError> {
    // The first read pins a single WAL snapshot for every fact assembled below.
    let observed_seq: i64 = connection.query_row(
        "SELECT next - 1 FROM sequence WHERE name = 'facts'",
        [],
        |row| row.get(0),
    )?;
    let claim = load_claim_row(connection, id)?;
    let spec = load_spec(connection, &claim.spec.spec_id, claim.spec.version)?;
    let workflow = load_workflow(connection, &claim.workflow)?;
    let authorization = load_authorization(connection, id, claim.authorization_version)?;
    let (authorization_latest_version, latest_authorization) = connection
        .query_row(
            "SELECT max(version) FROM authorization WHERE claim_id = ?1",
            [id.as_ref()],
            |row| row.get::<_, Option<u32>>(0),
        )?
        .map_or(Ok((authorization.version, None)), |latest| {
            if latest > authorization.version {
                let value = load_authorization(connection, id, latest)?;
                if value.version != latest {
                    return Err(StoreError::InvalidData(format!(
                        "authorization row 身分與版本不一致：預期 {id} v{latest}，實際 v{}",
                        value.version
                    )));
                }
                Ok((latest, Some(value)))
            } else {
                Ok((latest, None))
            }
        })?;
    let authorization_latest_seq = if authorization_latest_version > authorization.version {
        connection
            .query_row(
                "SELECT created_seq FROM authorization WHERE claim_id = ?1 AND version = ?2",
                params![id.as_ref(), authorization_latest_version],
                |row| row.get::<_, i64>(0),
            )
            .optional()?
            .map(|seq| u64::try_from(seq).map(Seq))
            .transpose()
            .map_err(|_| StoreError::InvalidData("authorization created_seq 超出範圍".into()))?
    } else {
        None
    };
    let (spec_latest_version, latest_spec) = connection
        .query_row(
            "SELECT max(version) FROM specs WHERE spec_id = ?1",
            [claim.spec.spec_id.as_ref()],
            |row| row.get::<_, Option<u32>>(0),
        )?
        .map_or(Ok((spec.version, None)), |latest| {
            if latest > spec.version {
                load_spec(connection, &claim.spec.spec_id, latest)
                    .map(|value| (latest, Some(value)))
            } else {
                Ok((latest, None))
            }
        })?;
    let plan: Option<Plan> = connection
        .query_row(SELECT_LATEST_PLAN, [id.as_ref()], read_definition)
        .optional()?
        .transpose()?;
    // 免審 decision 可早於採納提交，只有 plans 實際綁定的 decision 能固定授權。
    let plan_adoption_authorization = if let Some(plan) = plan
        .as_ref()
        .filter(|plan| latest_authorization.is_some() && plan.planning_risk.is_high())
    {
        connection
            .query_row(
                "SELECT a.content_json FROM plans p
             JOIN decisions d ON d.decision_id = p.adopted_decision_id AND d.claim_id = p.claim_id
             JOIN authorization a ON a.claim_id = p.claim_id AND a.created_seq <= d.created_seq
             WHERE p.plan_id = ?1 AND p.revision = ?2 AND p.claim_id = ?3
             ORDER BY a.version DESC LIMIT 1",
                params![plan.id.as_ref(), plan.revision, id.as_ref()],
                read_definition,
            )
            .optional()?
            .transpose()?
    } else {
        None
    };
    let candidates = load_candidates(connection, id)?;
    let ship_candidates = load_ship_candidates(connection, id)?;
    let jobs = load_jobs(connection, id)?;
    let evidence = load_evidence(connection, id)?;
    let pending_results = load_job_results(connection, id)?;
    let git_operations = load_git_operations(connection, id)?;
    let decisions = load_decisions(connection, id)?;
    let judgments = load_judgments(connection, id)?;
    let budgets = load_budgets(connection, id)?;
    let ledger = if let ClaimRead::Dispatch(visit) = &mut source {
        visit_ledger(connection, id, None, *visit)?;
        Vec::new()
    } else {
        load_ledger(connection, id)?
    };
    let snapshots = load_latest_snapshots(connection, &claim, &git_operations)?;
    let queue = load_queue(connection, &claim, &snapshots)?;
    let children = load_children(connection, &claim, &workflow)?;
    let child_spawns = m5::load_child_spawns(connection, id)?;
    let spawn_record = if claim.parent.is_some() {
        m5::load_spawn_record(connection, id)?
    } else {
        None
    };
    let parent_declares_child_output = match spawn_record.as_ref() {
        Some(spawn) => {
            let plan = connection
                .query_row(
                    SELECT_LATEST_PLAN,
                    [spawn.parent.as_ref()],
                    read_definition::<Plan>,
                )
                .optional()?
                .and_then(Result::ok);
            Some(plan.is_some_and(|plan| {
                thala_domain::child_claim::plan_declares_child_output(&plan, &spawn.name)
            }))
        }
        None => None,
    };
    let unresolved_isolation_incidents =
        m5::load_claim_unresolved_isolation_incidents(connection, id)?;
    let isolation_retried_attempts = m5::load_claim_isolation_retried_attempts(connection, id)?;
    let (authorization_revisions, automatic) = scheduling::authorization_sources(
        connection,
        id,
        authorization_latest_seq.is_some() && spawn_record.is_some(),
    )?;
    let authorization_latest_automatic = automatic || decisions.iter().any(|decision| {
        matches!(decision.kind, DecisionKind::AuthorizationChanged { version } if version == authorization_latest_version)
    });
    let mut gates = Vec::new();
    let mut gate_sources = BTreeMap::new();
    visit_gate_records(connection, &claim.repo, &mut |record| {
        gate_sources.insert(record.gate.identity(), record.source_commit);
        gates.push(record.gate);
    })?;
    let evidence_seq = load_evidence_seq(connection, id)?;
    let candidate_touched_paths = load_candidate_touched_paths(connection, id)?;
    let worktrees = load_worktrees(connection, id)?;
    let candidate_refs = load_candidate_refs(connection, id)?;
    let cleanup_candidate_references = load_cleanup_candidate_references(connection, id, &claim)?;
    let effective = latest_authorization.as_ref().unwrap_or(&authorization);
    let mut resources = load_resources(connection, effective, source)?;
    resources.concurrency_limits = active_concurrency_limits(
        connection,
        id,
        [Some(&authorization), latest_authorization.as_ref()],
    )?;
    let blocked_deadline_passed = effective.blocked_ask_after_secs.is_none();
    // The schema has no daemon runtime authority. The empty value marks this external fact as
    // unavailable; adapters with the current runtime id supply it alongside the loaded facts.
    let current_runtime_instance_id = String::new();
    Ok(ClaimFacts {
        authorization_revisions,
        scheduling: None,
        claim,
        spec,
        spec_latest_version,
        latest_spec,
        authorization_latest_version,
        latest_authorization,
        authorization_latest_seq,
        authorization_latest_automatic,
        plan_adoption_authorization,
        authorization,
        plan,
        workflow,
        gates,
        candidates,
        ship_candidates,
        evidence,
        jobs,
        pending_results,
        git_operations,
        snapshots,
        observed_seq: seq(observed_seq)?,
        decisions,
        judgments,
        ledger,
        budgets,
        children,
        merge_queue: queue,
        resources,
        blocked_deadline_passed,
        current_runtime_instance_id,
        evidence_seq,
        candidate_touched_paths,
        gate_sources,
        worktrees,
        candidate_refs,
        cleanup_candidate_references,
        exited_process_trees: BTreeSet::new(),
        launch_pending_jobs: BTreeSet::new(),
        api_reserved_jobs: BTreeSet::new(),
        api_budget_models: None,
        adopted_skill_list: None,
        child_spawns,
        spawn_record,
        child_outputs: BTreeMap::new(),
        parent_declares_child_output,
        unresolved_isolation_incidents,
        isolation_retried_attempts,
    })
}

/// Collect references that can outlive the currently loaded claim's local job/child facts.
/// This is intentionally separate from `jobs`: dispatch remains claim-scoped while cleanup sees
/// current jobs in other claims and an accepted child output exposed to an open parent claim.
/// M5（§13.5 row 33, m5-owner-64）: an integrator's `child_inputs` are references too.
fn load_cleanup_candidate_references(
    connection: &Connection,
    claim_id: &ClaimId,
    claim: &Claim,
) -> Result<BTreeSet<CandidateId>, StoreError> {
    let mut references = BTreeSet::new();
    let mut statement = connection.prepare_cached(
        "SELECT json_extract(j.input_manifest_json, '$.candidate_input')
         FROM jobs j
         WHERE j.claim_id <> ?1 AND j.is_current = 1
           AND NOT (j.state = 'terminal' AND j.terminal_collected = 1)
           AND json_type(j.input_manifest_json, '$.candidate_input') = 'text'
         UNION
         SELECT s.source_candidate_id
         FROM jobs j JOIN ship_candidates s
           ON s.ship_candidate_id = json_extract(j.input_manifest_json, '$.ship_candidate_input')
         WHERE j.claim_id <> ?1 AND j.is_current = 1
           AND NOT (j.state = 'terminal' AND j.terminal_collected = 1)
           AND json_type(j.input_manifest_json, '$.ship_candidate_input') = 'text'
         UNION
         SELECT input.value
         FROM jobs j, json_each(j.input_manifest_json, '$.child_inputs') input
         WHERE j.claim_id <> ?1 AND j.is_current = 1
           AND NOT (j.state = 'terminal' AND j.terminal_collected = 1)
           AND json_type(j.input_manifest_json, '$.child_inputs') = 'object'
           AND input.type = 'text'",
    )?;
    for row in statement.query_map([claim_id.as_ref()], |row| row.get::<_, String>(0))? {
        references.insert(CandidateId::from(row?));
    }
    drop(statement);

    if claim.parent.is_some() {
        let terminal_candidate: Option<String> = connection
            .query_row(
                "SELECT candidate.candidate_id
                 FROM claims child
                 JOIN claims parent ON parent.claim_id = child.parent_claim_id
                 JOIN candidates candidate ON candidate.claim_id = child.claim_id
                 WHERE child.claim_id = ?1 AND parent.closure_kind IS NULL
                   AND candidate.accepted_seq IS NOT NULL
                 ORDER BY candidate.accepted_seq DESC, candidate.candidate_id DESC LIMIT 1",
                [claim_id.as_ref()],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(candidate) = terminal_candidate {
            references.insert(CandidateId::from(candidate));
        }
    }
    Ok(references)
}

fn load_latest_snapshots(
    connection: &Connection,
    claim: &Claim,
    git_operations: &[GitOperation],
) -> Result<BTreeMap<SnapshotKind, Snapshot>, StoreError> {
    // 每個 kind 只取最後會被採用的那一列（#105）：依 (observed_seq, snapshot_id) 由大到小走訪，
    // 遇到第一列屬於該 claim 者即停止；多數 kind 一律屬於，只會讀取並解析一列。
    // 走 snapshots_kind_seq(kind, observed_seq DESC) 索引，成本不隨 snapshot 總數成長。
    // DISTINCT 仍會掃完每筆索引。逐次查詢下一個 kind，保留未知 kind 的錯誤檢查。
    let mut kinds_statement = connection.prepare_cached(
        "WITH RECURSIVE kinds(kind) AS (
           SELECT min(kind) FROM snapshots
           UNION ALL
           SELECT (SELECT min(s.kind) FROM snapshots s WHERE s.kind > kinds.kind)
           FROM kinds WHERE kind IS NOT NULL
         ) SELECT kind FROM kinds WHERE kind IS NOT NULL",
    )?;
    let kind_names = kinds_statement
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    let mut statement = connection.prepare_cached(
        "SELECT snapshot_id, body_json FROM snapshots s
         WHERE kind = ?1 AND NOT EXISTS (
           SELECT 1 FROM isolated_snapshots i WHERE i.snapshot_id = s.snapshot_id
         )
         ORDER BY observed_seq DESC, snapshot_id DESC",
    )?;
    let mut snapshots = BTreeMap::new();
    for kind_name in kind_names {
        let kind: SnapshotKind = decode_quoted(&kind_name).map_err(|error| {
            StoreError::InvalidData(format!("snapshot kind {kind_name} 錯誤：{error}"))
        })?;
        let mut rows = statement.query([kind_name.as_str()])?;
        while let Some(row) = rows.next().map_err(|error| {
            if kind == SnapshotKind::Quota {
                runtime_snapshots::locate_unreadable(connection, &kind_name, error)
            } else {
                error.into()
            }
        })? {
            let id: String = row.get(0)?;
            if matches!(
                kind,
                SnapshotKind::PullRequest | SnapshotKind::ProviderStatus
            ) && !crate::forge::snapshot_matches_repo(connection, &id, claim.repo.as_ref())?
            {
                continue;
            }
            let body_json: String = row.get(1)?;
            let body: SnapshotBody = decode(&body_json).map_err(|error| {
                StoreError::InvalidData(format!("snapshot {id} body 錯誤：{error}"))
            })?;
            if !snapshot_belongs_to_claim(kind, &body, claim, git_operations) {
                continue;
            }
            let snapshot =
                load_snapshot(connection, &SnapshotId::from(id.clone())).map_err(|error| {
                    StoreError::InvalidData(format!("snapshot {id} 無法載入：{error}"))
                })?;
            snapshots.insert(snapshot.kind, snapshot);
            break;
        }
    }
    Ok(snapshots)
}

fn snapshot_belongs_to_claim(
    kind: SnapshotKind,
    body: &SnapshotBody,
    claim: &Claim,
    git_operations: &[GitOperation],
) -> bool {
    match (kind, body) {
        (SnapshotKind::GitTargetTip, SnapshotBody::GitTargetTip(target)) => {
            target.repo == claim.repo && target.branch == claim.target_branch
        }
        (SnapshotKind::PullRequest, SnapshotBody::PullRequest { number, .. }) => {
            git_operations.iter().any(|operation| {
                if operation.kind != GitOperationKind::CreatePullRequest {
                    return false;
                }
                matches!(
                    &operation.result,
                    Some(GitOperationResult::Succeeded {
                        pr_number: Some(pr_number),
                        ..
                    }) if pr_number == number
                )
            })
        }
        (SnapshotKind::GitTargetTip | SnapshotKind::PullRequest, _) => false,
        _ => true,
    }
}

fn load_queue(
    connection: &Connection,
    claim: &Claim,
    snapshots: &BTreeMap<SnapshotKind, Snapshot>,
) -> Result<thala_domain::merge_queue::MergeQueueView, StoreError> {
    let key = crate::merge_queue::key_for(claim.repo.clone(), claim.target_branch.clone());
    let queue = crate::merge_queue::load_through(connection, key, Some(&claim.id))?;
    let tip = snapshots
        .get(&SnapshotKind::GitTargetTip)
        .and_then(|snapshot| match &snapshot.body {
            SnapshotBody::GitTargetTip(target)
                if target.repo == claim.repo && target.branch == claim.target_branch =>
            {
                Some(target.commit.clone())
            }
            _ => None,
        })
        .ok_or_else(|| {
            StoreError::InvalidData(format!(
                "缺少目標分支 snapshot：{}/{}",
                claim.repo, claim.target_branch
            ))
        })?;
    Ok(queue.view_for(&claim.id, tip))
}

fn load_children(
    connection: &Connection,
    claim: &Claim,
    workflow: &Workflow,
) -> Result<Vec<ChildClaimFact>, StoreError> {
    let mut statement = connection.prepare(
        "SELECT claim_id, workflow_identity, child_name, closure_kind, closure_json
         FROM claims WHERE parent_claim_id = ?1 ORDER BY claim_id",
    )?;
    let rows = statement.query_map([claim.id.as_ref()], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, Option<String>>(2)?,
            row.get::<_, Option<String>>(3)?,
            row.get::<_, Option<String>>(4)?,
        ))
    })?;
    let declarations = &workflow.children;
    rows.map(|row| {
        let (id, identity, child_name, closure_kind, closure_json) = row?;
        let child_workflow: WorkflowIdentity = decode_quoted(&identity)?;
        let mut matching = declarations.iter().filter(|declaration| match &child_name {
            Some(name) => declaration.name.as_ref() == name,
            None => declaration.workflow == child_workflow,
        });
        let declaration = matching.next().ok_or_else(|| {
            StoreError::InvalidData(format!("child claim 沒有對應 declaration：{id}"))
        })?;
        if matching.next().is_some() {
            return Err(StoreError::InvalidData(format!(
                "child workflow identity 對應多個名稱，無法判定 child name：{id}"
            )));
        }
        let candidate: Option<String> = connection.query_row(
            "SELECT candidate_id FROM candidates WHERE claim_id = ?1 AND accepted_seq IS NOT NULL ORDER BY accepted_seq DESC LIMIT 1",
            [&id],
            |row| row.get(0),
        ).optional()?;
        let closure = match (closure_kind.as_deref(), closure_json.as_deref()) {
            (None, None) => None,
            (Some("reject"), Some(source)) => Some(decode_reject(source, serde_json::from_value)?),
            (Some("done"), Some(source)) => Some(decode(source)?),
            (Some(kind), Some(_)) => {
                return Err(StoreError::InvalidData(format!(
                    "未知 child closure kind：{kind}"
                )))
            }
            _ => {
                return Err(StoreError::InvalidData(format!(
                    "child closure kind 與 JSON 不完整：{id}"
                )))
            }
        };
        Ok(ChildClaimFact {
            id: ClaimId::from(id),
            name: declaration.name.clone(),
            closure,
            terminal_candidate: candidate.map(CandidateId::from),
        })
    })
    .collect()
}

#[cfg(test)]
fn load_evidence_gate(
    connection: &Connection,
    producer: &EvidenceProducer,
) -> Result<Option<Gate>, StoreError> {
    let repo = gate_scope::legacy_owner(connection)?
        .ok_or_else(|| StoreError::InvalidData("找不到舊 gate 的 repo".into()))?;
    load_repo_evidence_gate(connection, &repo, producer)
}

/// 驗收 evidence 只使用該 repo 第一筆符合的 gate。其他同 repo 列仍須按原來的順序核對。
pub(crate) fn load_repo_evidence_gate(
    connection: &Connection,
    repo: &RepoId,
    producer: &EvidenceProducer,
) -> Result<Option<Gate>, StoreError> {
    let mut selected = None;
    visit_gate_records(connection, repo, &mut |record| {
        if let EvidenceProducer::Gate { identity } = producer {
            if selected.is_none() && record.gate.identity() == *identity {
                selected = Some(record.gate);
            }
        }
    })?;
    Ok(selected)
}

fn visit_gate_records(
    connection: &Connection,
    repo: &RepoId,
    visit: &mut dyn FnMut(GateRecord),
) -> Result<(), StoreError> {
    visit_gate_rows(
        connection,
        repo,
        &mut |gate, source_commit, content_digest, created_seq| {
            gate.validate()
                .map_err(|error| StoreError::InvalidData(error.to_string()))?;
            let content_digest = digest(content_digest)?;
            if Digest::of(&gate) != content_digest {
                return Err(StoreError::InvalidData(format!(
                    "gate {}@{} content_digest 不一致",
                    gate.id, gate.revision.0
                )));
            }
            visit(GateRecord {
                gate,
                source_commit,
                content_digest,
                created_seq: seq(created_seq)?,
            });
            Ok(())
        },
    )
}

// plan 採用只解碼摘要和核對序號，保留與載入 claim 不同的檢查和錯誤。
pub(crate) fn load_plan_gates(
    connection: &Connection,
    repo: &RepoId,
) -> Result<(Vec<Gate>, BTreeMap<GateIdentity, CommitId>), StoreError> {
    let mut gates = Vec::new();
    let mut sources = BTreeMap::new();
    visit_gate_rows(
        connection,
        repo,
        &mut |gate, source, content_digest, created_seq| {
            digest(content_digest)?;
            if created_seq < 0 {
                return Err(StoreError::InvalidData("gate created_seq 為負值".into()));
            }
            sources.insert(gate.identity(), source);
            gates.push(gate);
            Ok(())
        },
    )?;
    Ok((gates, sources))
}

type VisitGateRow<'a> = dyn FnMut(Gate, CommitId, &str, i64) -> Result<(), StoreError> + 'a;

fn visit_gate_rows(
    connection: &Connection,
    repo: &RepoId,
    visit: &mut VisitGateRow<'_>,
) -> Result<(), StoreError> {
    let prefix = gate_scope::prefix(repo);
    let legacy = gate_scope::legacy_owner(connection)?.as_ref() == Some(repo);
    // 先限縮到該 repo 再解碼、檢查摘要；依原 gate id 排序，讓舊版和新 revision 排在一起。
    let mut statement = connection.prepare_cached(
        "SELECT CASE WHEN gate_id GLOB '/*' THEN substr(gate_id, length(?1) + 1)
                     ELSE gate_id END AS original_id,
                revision, how_to_execute, required_environment, evidence_surfaces_json,
                ship_required, implementation_paths_json, source_commit, content_digest, created_seq
         FROM gates WHERE instr(gate_id, ?1) = 1 OR (?2 AND gate_id NOT GLOB '/*')
         ORDER BY original_id, revision",
    )?;
    let mut rows = statement.query(params![prefix, legacy])?;
    while let Some(row) = rows.next()? {
        let id: String = row.get(0)?;
        let revision = row.get(1)?;
        let how_to_execute = row.get(2)?;
        let required_environment = row.get(3)?;
        let surfaces = text_column(row, 4)?;
        let ship_required: i64 = row.get(5)?;
        let paths = text_column(row, 6)?;
        let source_commit: String = row.get(7)?;
        let content_digest = text_column(row, 8)?;
        let created_seq = row.get(9)?;
        let gate = Gate {
            id: thala_domain::ids::GateId::from(id),
            revision: thala_domain::ids::GateRevision(revision),
            how_to_execute,
            required_environment,
            evidence_surfaces: decode(&surfaces)?,
            ship_required: ship_required != 0,
            implementation_paths: decode(&paths)?,
        };
        visit(
            gate,
            CommitId::from(source_commit),
            &content_digest,
            created_seq,
        )?;
    }
    Ok(())
}

/// 載入完整 gate 歷史，包含已關閉的記錄。
pub fn load_dispatch_gates(
    connection: &Connection,
) -> Result<Vec<thala_domain::release::DispatchGateRecord>, StoreError> {
    read_dispatch_gates(connection, false)
}

/// 核對同樣的歷史，但只保留尚未關閉的 gate，供派工與 git 操作等判斷使用。
pub fn load_open_dispatch_gates(
    connection: &Connection,
) -> Result<Vec<thala_domain::release::DispatchGateRecord>, StoreError> {
    read_dispatch_gates(connection, true)
}

fn read_dispatch_gates(
    connection: &Connection,
    open_only: bool,
) -> Result<Vec<thala_domain::release::DispatchGateRecord>, StoreError> {
    let mut statement = connection.prepare(
        "SELECT reason, opened_seq, closed_seq, detail FROM dispatch_gates
         ORDER BY opened_seq, gate_id",
    )?;
    let mut rows = statement.query([])?;
    let mut gates = Ok(Vec::new());
    while let Some(row) = rows.next()? {
        // 原本先取出所有欄位才解碼。保留第一個解碼錯誤，後續 SQLite 欄位錯誤仍優先回報。
        let reason = text_column(row, 0)?;
        let opened_seq = row.get::<_, i64>(1)?;
        let closed_seq = row.get::<_, Option<i64>>(2)?;
        let detail = text_column(row, 3)?;
        gates = gates.and_then(|mut records| {
            let reason = decode_quoted(&reason)?;
            let opened_seq = Seq(u64::try_from(opened_seq)
                .map_err(|_| StoreError::InvalidData("dispatch gate 序號為負值".into()))?);
            let closed_seq = closed_seq
                .map(|value| {
                    u64::try_from(value).map(Seq).map_err(|_| {
                        StoreError::InvalidData("dispatch gate close 序號為負值".into())
                    })
                })
                .transpose()?;
            if !open_only || closed_seq.is_none() {
                records.push(thala_domain::release::DispatchGateRecord {
                    reason,
                    opened_seq,
                    closed_seq,
                    detail: detail.into_owned(),
                });
            }
            Ok(records)
        });
    }
    gates
}

fn load_evidence_seq(
    connection: &Connection,
    claim: &ClaimId,
) -> Result<BTreeMap<EvidenceId, Seq>, StoreError> {
    let mut statement = connection.prepare(
        "SELECT evidence_id, created_seq FROM evidence WHERE claim_id = ?1 ORDER BY evidence_id",
    )?;
    let rows = statement.query_map([claim.as_ref()], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
    })?;
    rows.map(|row| {
        let (id, created_seq) = row?;
        Ok((EvidenceId::from(id), seq(created_seq)?))
    })
    .collect()
}

fn load_candidate_touched_paths(
    connection: &Connection,
    claim: &ClaimId,
) -> Result<BTreeMap<CandidateId, BTreeSet<String>>, StoreError> {
    let mut statement = connection.prepare(
        "SELECT candidate_id, touched_paths_json FROM candidates
         WHERE claim_id = ?1 AND touched_paths_json IS NOT NULL ORDER BY candidate_id",
    )?;
    let rows = statement.query_map([claim.as_ref()], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })?;
    rows.map(|row| {
        let (candidate, paths) = row?;
        Ok((CandidateId::from(candidate), decode(&paths)?))
    })
    .collect()
}

pub(crate) fn load_worktrees(
    connection: &Connection,
    claim: &ClaimId,
) -> Result<Vec<WorktreeRecord>, StoreError> {
    let mut statement = connection.prepare(
        "SELECT worktree_id, job_id, attempt, claim_id, path, branch, temp_ref
         FROM worktrees WHERE claim_id = ?1 ORDER BY created_seq, worktree_id",
    )?;
    let rows = statement.query_map([claim.as_ref()], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, u32>(2)?,
            row.get::<_, String>(3)?,
            row.get::<_, String>(4)?,
            row.get::<_, Option<String>>(5)?,
            row.get::<_, Option<String>>(6)?,
        ))
    })?;
    let rows = rows.collect::<Result<Vec<_>, _>>()?;
    rows.into_iter()
        .map(|(id, job, attempt, claim, path, branch, temp_ref)| {
            let intent = WorktreeIntent {
                id: WorktreeId(id.clone()),
                job: JobRef {
                    job: JobId::from(job),
                    attempt,
                },
                claim: ClaimId::from(claim),
                path,
                branch: branch.map(BranchName::from),
                temp_ref,
            };
            let mut record = WorktreeRecord {
                intent,
                events: Vec::new(),
            };
            let mut events = connection.prepare(
                "SELECT seq, kind, detail_json FROM worktree_events
                 WHERE worktree_id = ?1 ORDER BY seq",
            )?;
            let rows = events.query_map([id.as_str()], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            })?;
            for row in rows {
                let (event_seq, kind, detail) = row?;
                let event = match kind.as_str() {
                    "intended" => WorktreeEvent::Intended,
                    "created" => WorktreeEvent::Created,
                    "deleted" => WorktreeEvent::Deleted,
                    "cleanup_failed" => {
                        let detail: serde_json::Value = decode(&detail)?;
                        let reason = detail
                            .get("reason")
                            .and_then(|value| value.as_str())
                            .ok_or_else(|| {
                                StoreError::InvalidData("cleanup_failed 缺少 reason".into())
                            })?;
                        WorktreeEvent::CleanupFailed {
                            reason: reason.to_owned(),
                        }
                    }
                    _ => {
                        return Err(StoreError::InvalidData(format!(
                            "未知 worktree event：{kind}"
                        )))
                    }
                };
                record = record
                    .apply(seq(event_seq)?, event)
                    .map_err(|error| StoreError::InvalidData(error.to_string()))?;
            }
            Ok(record)
        })
        .collect()
}

fn load_candidate_refs(
    connection: &Connection,
    claim: &ClaimId,
) -> Result<Vec<CandidateRefRecord>, StoreError> {
    let mut statement = connection.prepare(
        "SELECT candidate_id, ref_name, created_by, recycled_by, retain_until_unix
         FROM candidate_refs WHERE claim_id = ?1 ORDER BY ref_name",
    )?;
    let rows = statement.query_map([claim.as_ref()], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, Option<String>>(3)?,
            row.get::<_, Option<i64>>(4)?,
        ))
    })?;
    rows.map(|row| {
        let (candidate, ref_name, created_by, recycled_by, retain_until_unix) = row?;
        Ok(CandidateRefRecord {
            claim: claim.clone(),
            candidate: CandidateId::from(candidate),
            ref_name,
            created_by: OperationId::from(created_by),
            recycled_by: recycled_by.map(OperationId::from),
            retain_until_unix,
        })
    })
    .collect()
}

/// §8.2 第 2～3 點（WP7「由 store 先算好」，§14.6 待記）：其他 active claim（占 slot：current Ready
/// 或 launched 未收取）最新授權的逐維最小值。各判定點再以自己的授權經 `effective_concurrency_limit`
/// 取最小值，即 min（本 claim，所有其他 active claim）。沒有其他 active claim、或它們都不比本 claim
/// 任一授權版本更嚴時為 None：各判定點只看本 claim 授權，M1～M4 的 facts 逐欄不變。
fn active_concurrency_limits(
    connection: &Connection,
    claim: &ClaimId,
    own: [Option<&Authorization>; 2],
) -> Result<Option<thala_domain::resource::ConcurrencyLimitRecord>, StoreError> {
    let mut statement = connection.prepare(
        "SELECT a.content_json FROM authorization a
         WHERE a.claim_id <> ?1
           AND a.version = (SELECT max(b.version) FROM authorization b WHERE b.claim_id = a.claim_id)
           AND a.claim_id IN (SELECT j.claim_id FROM jobs j
             WHERE (j.state = 'ready' AND j.is_current = 1)
                OR (j.state = 'launched' AND j.terminal_collected = 0))",
    )?;
    let others = statement
        .query_map([claim.as_ref()], |row| row.get::<_, String>(0))?
        .map(|row| decode::<Authorization>(&row?))
        .collect::<Result<Vec<_>, _>>()?;
    drop(statement);
    let (Some(global), Some(per_subscription)) = (
        others
            .iter()
            .map(|auth| auth.max_concurrent_jobs_global)
            .min(),
        others
            .iter()
            .map(|auth| auth.max_concurrent_jobs_per_subscription)
            .min(),
    ) else {
        return Ok(None);
    };
    let own = own.into_iter().flatten().collect::<Vec<_>>();
    let own_global = own
        .iter()
        .map(|auth| auth.max_concurrent_jobs_global)
        .max()
        .unwrap_or(0);
    let own_per_subscription = own
        .iter()
        .map(|auth| auth.max_concurrent_jobs_per_subscription)
        .max()
        .unwrap_or(0);
    Ok(
        (global < own_global || per_subscription < own_per_subscription).then(|| {
            thala_domain::resource::ConcurrencyLimitRecord {
                global,
                default_per_subscription: per_subscription,
                per_subscription: BTreeMap::new(),
                per_provider: BTreeMap::new(),
            }
        }),
    )
}

fn load_stored_subscriptions(
    connection: &Connection,
) -> Result<Vec<SubscriptionAvailability>, StoreError> {
    let mut statement = connection.prepare_cached(
        "SELECT body_json FROM snapshots s WHERE kind = 'quota'
         AND NOT EXISTS (SELECT 1 FROM isolated_snapshots i WHERE i.snapshot_id = s.snapshot_id)
         ORDER BY observed_seq DESC",
    )?;
    let mut rows = statement.query([])?;
    let mut subscriptions = BTreeMap::<(String, AgentModel), SubscriptionAvailability>::new();
    while let Some(row) = rows
        .next()
        .map_err(|error| runtime_snapshots::locate_unreadable(connection, "quota", error))?
    {
        let body: SnapshotBody = decode(&text_column(row, 0)?)?;
        if let SnapshotBody::Quota(value) = body {
            subscriptions
                .entry((value.subscription.clone(), value.agent_model.clone()))
                .or_insert(value);
        }
    }
    Ok(subscriptions.into_values().collect())
}

fn load_resources(
    connection: &Connection,
    authorization: &Authorization,
    source: ClaimRead<'_>,
) -> Result<ResourceFacts, StoreError> {
    // runtime 會重建 subscriptions。完整核對成功時，同一交易內不必再反向解碼全部 quota。
    // 若發現損壞，仍按原順序讀取，保留 JSON 與其他 facts 的錯誤優先權。
    let reservations = match source {
        ClaimRead::Dispatch(_) => ReservationRows::Validate,
        _ => ReservationRows::All,
    };
    let subscriptions = match source {
        ClaimRead::Stored(Some(stored)) => stored,
        ClaimRead::Stored(None) | ClaimRead::Dispatch(_) => load_stored_subscriptions(connection)?,
        ClaimRead::Runtime(verified) => {
            *verified = load_runtime_quotas(connection);
            if verified.is_ok() {
                Vec::new()
            } else {
                load_stored_subscriptions(connection)?
            }
        }
    };
    // This query runs inside the read transaction opened by `load_claim_facts`, so counts for
    // every claim share the same SQLite snapshot as the rest of ClaimFacts.
    let (running_global, per_subscription) =
        count_job_groups(connection, JobGroup::CurrentLaunched)?;
    let api_budget_remaining = load_api_budget_remaining(connection)?;
    let subscription_reservations = load_subscription_reservations(connection, reservations)?;
    Ok(ResourceFacts {
        subscriptions,
        api_budget_remaining,
        running_jobs_global: running_global,
        running_jobs_per_subscription: per_subscription,
        // store 不知道設定的 worktree 上限。Core 會以 `worktree_capacity` 重算（見 `m5_concurrency::apply`）。
        workspace_capacity: authorization
            .max_concurrent_jobs_global
            .saturating_sub(count_live_worktrees(connection)?),
        subscription_reservations,
        concurrency_limits: None,
        running_jobs_per_provider: Default::default(),
        provider_of_model: Default::default(),
        capability_tiers: None,
        reviewer_tier_rule: Default::default(),
        reservation_quota_pct: Default::default(),
        policy_slot_caps: Default::default(),
    })
}

pub(crate) enum ReservationRows<'a> {
    All,
    Validate,
    Open(&'a str),
}

pub(crate) fn load_subscription_reservations(
    connection: &Connection,
    selection: ReservationRows<'_>,
) -> Result<Vec<SubscriptionReservationRecord>, StoreError> {
    let mut statement = connection.prepare(
        "SELECT job_id, attempt, subscription, quota_pct, reserved_seq, released_seq
         FROM subscription_reservations ORDER BY reserved_seq, job_id, attempt",
    )?;
    let mut rows = statement.query([])?;
    let mut records = Vec::new();
    let mut invalid = None;
    while let Some(row) = rows.next()? {
        let job = text_column(row, 0)?;
        let attempt = row.get::<_, u32>(1)?;
        let subscription = text_column(row, 2)?;
        let quota_pct = row.get::<_, u8>(3)?;
        let reserved = row.get::<_, i64>(4)?;
        let released = row.get::<_, Option<i64>>(5)?;
        // 初讀時 SQLite 欄位錯誤優先於負序號。交易內重讀則沿用負序號視為 0 的規則。
        if let ReservationRows::Open(name) = selection {
            if subscription != name || released.is_some() {
                continue;
            }
        } else {
            if invalid.is_none() {
                invalid = [Some(reserved), released]
                    .into_iter()
                    .flatten()
                    .find(|n| *n < 0);
            }
            if invalid.is_some() || matches!(selection, ReservationRows::Validate) {
                continue;
            }
        }
        records.push(SubscriptionReservationRecord {
            subscription: subscription.into_owned(),
            job: JobRef {
                job: JobId::from(job.into_owned()),
                attempt,
            },
            slot: true,
            quota_pct,
            reserved_seq: Seq(u64::try_from(reserved).unwrap_or_default()),
            released_seq: released.map(|n| Seq(u64::try_from(n).unwrap_or_default())),
        });
    }
    if let Some(value) = invalid {
        seq(value)?;
    }
    Ok(records)
}

pub(crate) fn api_budget_version(budget_id: &str) -> Option<u32> {
    let version = budget_id
        .rsplit_once(":v")
        .and_then(|(_, suffix)| suffix.parse::<u32>().ok())?;
    (version > 0).then_some(version)
}

/// Load the unthresholded remaining units for each configured pi profile.
/// Core applies the current `reserve_units_per_job` from its configuration.
pub fn load_api_budget_remaining_by_profile(
    connection: &Connection,
) -> Result<BTreeMap<String, Units>, StoreError> {
    Ok(load_api_budget_by_profile(connection)?
        .into_iter()
        .map(|(profile, budget)| (profile, budget.remaining_after_release(Units(0))))
        .collect())
}

pub struct ApiProfileBudgetFacts {
    limit: Units,
    consumed: Units,
    overrun: Units,
}

impl ApiProfileBudgetFacts {
    /// 先扣回本次預留，再套用現役總上限，避免上限降低或超支時高估餘額。
    pub fn remaining_after_release(&self, reserved: Units) -> Units {
        let Some(consumed) = self.consumed.0.checked_sub(reserved.0) else {
            return Units(0);
        };
        thala_domain::budget::api_profile_remaining(self.limit, Units(consumed), self.overrun)
    }
}

pub fn load_api_budget_by_profile(
    connection: &Connection,
) -> Result<BTreeMap<String, ApiProfileBudgetFacts>, StoreError> {
    let mut statement = connection.prepare(
        "SELECT DISTINCT provider FROM budgets
         WHERE scope = 'api' AND provider LIKE 'pi:%' AND unit_kind = 'kilo_tokens'
         ORDER BY provider",
    )?;
    let providers = statement
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    drop(statement);

    let mut profiles = BTreeMap::new();
    for provider in providers {
        let mut statement = connection.prepare(
            "SELECT budget_id, limit_units FROM budgets
             WHERE scope = 'api' AND provider = ?1 AND unit_kind = 'kilo_tokens'
             ORDER BY budget_id",
        )?;
        let rows = statement
            .query_map([&provider], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        drop(statement);

        let mut latest: Option<(u32, u64)> = None;
        for (budget_id, limit) in rows {
            let Some(version) = api_budget_version(&budget_id) else {
                eprintln!("忽略格式錯誤的 API budget id：{budget_id}");
                continue;
            };
            let limit = u64::try_from(limit)
                .map_err(|_| StoreError::InvalidData("API budget limit 為負值".into()))?;
            if latest
                .as_ref()
                .map_or(true, |(latest_version, _)| version > *latest_version)
            {
                latest = Some((version, limit));
            }
        }
        let Some((_, active_limit)) = latest else {
            continue;
        };
        let consumed: i64 = connection.query_row(
            "SELECT coalesce(sum(CASE kind WHEN 'reserve' THEN amount WHEN 'release' THEN -amount ELSE 0 END), 0)
             FROM budget_ledger WHERE budget_id IN
               (SELECT budget_id FROM budgets WHERE scope = 'api' AND provider = ?1 AND unit_kind = 'kilo_tokens')",
            [&provider],
            |row| row.get(0),
        )?;
        let consumed = u64::try_from(consumed.max(0))
            .map_err(|_| StoreError::InvalidData("API budget 用量超出範圍".into()))?;
        let profile = provider.strip_prefix("pi:").unwrap_or_default();
        let overrun: i64 = connection.query_row(
            "SELECT coalesce(sum(u.overrun_units), 0)
             FROM job_usage u JOIN job_api_reservations r USING(job_id, attempt)
             WHERE r.profile = ?1",
            [profile],
            |row| row.get(0),
        )?;
        let overrun = u64::try_from(overrun.max(0))
            .map_err(|_| StoreError::InvalidData("API budget overrun 超出範圍".into()))?;
        profiles.insert(
            profile.to_owned(),
            ApiProfileBudgetFacts {
                limit: Units(active_limit),
                consumed: Units(consumed),
                overrun: Units(overrun),
            },
        );
    }
    Ok(profiles)
}

fn load_api_budget_remaining(connection: &Connection) -> Result<Units, StoreError> {
    Ok(Units(
        load_api_budget_remaining_by_profile(connection)?
            .values()
            .fold(0u64, |total, remaining| total.saturating_add(remaining.0)),
    ))
}

const SELECT_JOB_USAGE: &str =
    "SELECT agent_harness, agent_model, source, input_tokens, output_tokens,
                    cache_read_tokens, cache_write_tokens, cost_micros
             FROM job_usage WHERE job_id = ?1 AND attempt = ?2";

/// Rebuild the immutable usage observation for one launched attempt.
pub fn load_job_usage(
    connection: &Connection,
    job: &JobRef,
) -> Result<Option<thala_domain::budget::UsageRecord>, StoreError> {
    read_job_usage(&mut connection.prepare(SELECT_JOB_USAGE)?, job)
}

#[allow(clippy::type_complexity)]
fn read_job_usage(
    statement: &mut rusqlite::Statement<'_>,
    job: &JobRef,
) -> Result<Option<thala_domain::budget::UsageRecord>, StoreError> {
    let row: Option<(String, String, String, i64, i64, i64, i64, Option<i64>)> = statement
        .query_row(params![job.job.as_ref(), job.attempt], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
                row.get(5)?,
                row.get(6)?,
                row.get(7)?,
            ))
        })
        .optional()?;
    row.map(
        |(harness, model, source, input, output, cache_read, cache_write, cost)| {
            let units = |value: i64, label: &str| {
                u64::try_from(value).map_err(|_| StoreError::InvalidData(format!("{label} 為負值")))
            };
            Ok(thala_domain::budget::UsageRecord {
                job: job.clone(),
                agent_model: AgentModel { harness, model },
                source: decode_quoted(&source)?,
                input_tokens: units(input, "input tokens")?,
                output_tokens: units(output, "output tokens")?,
                cache_read_tokens: units(cache_read, "cache read tokens")?,
                cache_write_tokens: units(cache_write, "cache write tokens")?,
                cost_micros: cost.map(|value| units(value, "usage cost")).transpose()?,
            })
        },
    )
    .transpose()
}

/// Load the durable fallback explanation recorded with a dispatch.
pub fn load_job_selection_trace(
    connection: &Connection,
    job: &JobRef,
) -> Result<Option<thala_domain::resource::FallbackTrace>, StoreError> {
    let json: Option<String> = connection
        .prepare_cached(
            "SELECT trace_json FROM job_selection_traces WHERE job_id = ?1 AND attempt = ?2",
        )?
        .query_row(params![job.job.as_ref(), job.attempt], |row| row.get(0))
        .optional()?;
    json.map(|value| decode_selection_trace(&value)).transpose()
}

fn decode_selection_trace(
    source: &str,
) -> Result<thala_domain::resource::FallbackTrace, StoreError> {
    Ok(serde_json::from_slice(source.as_bytes())?)
}

/// Load UID lease history, including its one-time process-clear and release sequence.
pub fn load_uid_leases(
    connection: &Connection,
    include_released: bool,
) -> Result<Vec<thala_domain::job::UidLeaseRecord>, StoreError> {
    let sql = if include_released {
        "SELECT lease_id, pool, uid, gid, job_id, attempt, leased_seq,
                processes_cleared_seq, released_seq
         FROM uid_leases ORDER BY leased_seq, lease_id"
    } else {
        "SELECT lease_id, pool, uid, gid, job_id, attempt, leased_seq,
                processes_cleared_seq, released_seq
         FROM uid_leases WHERE released_seq IS NULL ORDER BY leased_seq, lease_id"
    };
    let mut statement = connection.prepare(sql)?;
    let mut rows = statement.query([])?;
    let mut leases = Ok(Vec::new());
    while let Some(row) = rows.next()? {
        let id = text_column(row, 0)?;
        let pool = text_column(row, 1)?;
        let uid = row.get::<_, i64>(2)?;
        let gid = row.get::<_, i64>(3)?;
        let job = text_column(row, 4)?;
        let attempt = row.get::<_, u32>(5)?;
        let leased = row.get::<_, i64>(6)?;
        let cleared = row.get::<_, Option<i64>>(7)?;
        let released = row.get::<_, Option<i64>>(8)?;
        // 同 dispatch gate，後續 SQLite 欄位錯誤優先於已遇到的資料錯誤。
        leases = leases.and_then(|mut records| {
            let seq = |value: i64, label: &str| {
                u64::try_from(value)
                    .map(Seq)
                    .map_err(|_| StoreError::InvalidData(format!("{label} 為負值")))
            };
            records.push(thala_domain::job::UidLeaseRecord {
                id: thala_domain::job::UidLeaseId(id.into_owned()),
                pool: decode_quoted(&pool)?,
                uid: u32::try_from(uid)
                    .map_err(|_| StoreError::InvalidData("UID lease uid 超出 u32".into()))?,
                gid: u32::try_from(gid)
                    .map_err(|_| StoreError::InvalidData("UID lease gid 超出 u32".into()))?,
                job: JobRef {
                    job: JobId::from(job.into_owned()),
                    attempt,
                },
                leased_seq: seq(leased, "UID lease sequence")?,
                processes_cleared_seq: cleared
                    .map(|value| seq(value, "UID process-clear sequence"))
                    .transpose()?,
                released_seq: released
                    .map(|value| seq(value, "UID release sequence"))
                    .transpose()?,
            });
            Ok(records)
        });
    }
    leases
}

/// Load credential grants for one attempt in durable sequence order.
pub fn load_credential_grants(
    connection: &Connection,
    job: Option<&JobRef>,
) -> Result<Vec<thala_domain::job::CredentialGrantRecord>, StoreError> {
    let mut statement = connection.prepare(
        "SELECT grant_id, job_id, attempt, harness, files_json, state,
                refreshed_in_attempt, seq
         FROM credential_grants
         WHERE (?1 IS NULL OR (job_id = ?1 AND attempt = ?2))
         ORDER BY seq, grant_id",
    )?;
    let mut rows = statement.query(params![
        job.map(|value| value.job.as_ref()),
        job.map(|value| value.attempt)
    ])?;
    let mut grants = Ok(Vec::new());
    while let Some(row) = rows.next()? {
        let id = text_column(row, 0)?;
        let job_id = text_column(row, 1)?;
        let attempt = row.get::<_, u32>(2)?;
        let harness = text_column(row, 3)?;
        let files = text_column(row, 4)?;
        let state = text_column(row, 5)?;
        let refreshed = row.get::<_, Option<i64>>(6)?;
        let seq_value = row.get::<_, i64>(7)?;
        grants = grants.and_then(|mut records| {
            records.push(thala_domain::job::CredentialGrantRecord {
                id: thala_domain::job::CredentialGrantId(id.into_owned()),
                job: JobRef {
                    job: JobId::from(job_id.into_owned()),
                    attempt,
                },
                harness: decode_quoted(&harness)?,
                files: serde_json::from_str(&files)?,
                state: decode_quoted(&state)?,
                refreshed_in_attempt: refreshed
                    .map(|value| match value {
                        0 => Ok(false),
                        1 => Ok(true),
                        _ => Err(StoreError::InvalidData(
                            "credential refreshed_in_attempt 值無效".into(),
                        )),
                    })
                    .transpose()?,
                seq: Seq(u64::try_from(seq_value).map_err(|_| {
                    StoreError::InvalidData("credential grant sequence 為負值".into())
                })?),
            });
            Ok(records)
        });
    }
    grants
}

/// Load the immutable singleton database volume identity.
pub fn load_volume_identity(
    connection: &Connection,
) -> Result<Option<(thala_domain::release::VolumeSetKey, u64)>, StoreError> {
    let row: Option<(String, i64)> = connection
        .query_row(
            "SELECT volume_set_key, created_unix FROM volume_identity WHERE singleton = 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    row.map(|(key, created)| {
        Ok((
            thala_domain::release::VolumeSetKey(key),
            u64::try_from(created)
                .map_err(|_| StoreError::InvalidData("volume identity time 為負值".into()))?,
        ))
    })
    .transpose()
}

/// Load durable refresh timestamps and the last observed error for each refresh kind.
pub fn load_refresh_freshness(
    connection: &Connection,
) -> Result<Vec<thala_domain::release::RefreshFreshnessRecord>, StoreError> {
    let mut statement = connection
        .prepare("SELECT kind, last_ok_unix, last_error FROM refresh_freshness ORDER BY kind")?;
    let rows = statement
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, Option<i64>>(1)?,
                row.get::<_, Option<String>>(2)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    rows.into_iter()
        .map(|(kind, last_ok, last_error)| {
            Ok(thala_domain::release::RefreshFreshnessRecord {
                kind: decode_quoted(&kind)?,
                last_ok_unix: last_ok
                    .map(|value| {
                        u64::try_from(value).map_err(|_| {
                            StoreError::InvalidData("refresh last_ok 時間為負值".into())
                        })
                    })
                    .transpose()?,
                last_error,
            })
        })
        .collect()
}

/// Build the status and inspect cost projection from usage and ledger rows.
pub fn load_cost_view(
    connection: &Connection,
    claim: &ClaimId,
) -> Result<thala_domain::budget::CostView, StoreError> {
    let root: String = connection
        .prepare_cached("SELECT root_claim_id FROM claims WHERE claim_id = ?1")?
        .query_row([claim.as_ref()], |row| row.get(0))
        .optional()?
        .ok_or_else(|| StoreError::InvalidData(format!("claim 不存在：{claim}")))?;
    let tokens_for = |root_scope: bool| -> Result<u64, StoreError> {
        let sql = if root_scope {
            "SELECT coalesce(sum(u.input_tokens + u.output_tokens), 0)
             FROM job_usage u JOIN jobs j USING(job_id, attempt)
             JOIN claims c ON c.claim_id = j.claim_id WHERE c.root_claim_id = ?1"
        } else {
            "SELECT coalesce(sum(u.input_tokens + u.output_tokens), 0)
             FROM job_usage u JOIN jobs j USING(job_id, attempt) WHERE j.claim_id = ?1"
        };
        let id = if root_scope {
            root.as_str()
        } else {
            claim.as_ref()
        };
        let tokens: i64 = connection
            .prepare_cached(sql)?
            .query_row([id], |row| row.get(0))?;
        u64::try_from(tokens)
            .map_err(|_| StoreError::InvalidData("usage token total overflow".into()))
    };
    let claim_tokens = tokens_for(false)?;
    let root_tokens = tokens_for(true)?;
    let claim_jobs_settled: i64 = connection
        .prepare_cached(
            "SELECT coalesce(sum(l.amount), 0) FROM budget_ledger l
         JOIN budgets b USING(budget_id) JOIN jobs j USING(job_id, attempt)
         WHERE j.claim_id = ?1 AND l.kind = 'settle' AND b.scope <> 'api'
           AND b.unit_kind = 'job_units'",
        )?
        .query_row([claim.as_ref()], |row| row.get(0))?;
    let api_settled: i64 = connection
        .prepare_cached(
            "SELECT coalesce(sum(l.amount), 0) FROM budget_ledger l
         JOIN budgets b USING(budget_id) JOIN jobs j USING(job_id, attempt)
         JOIN job_api_reservations r USING(job_id, attempt)
         WHERE j.claim_id = ?1 AND l.kind = 'settle' AND b.scope = 'api'",
        )?
        .query_row([claim.as_ref()], |row| row.get(0))?;
    let (api_overrun, unobserved_jobs, cost_micros, usage_rows, priced_rows): (
        i64,
        i64,
        i64,
        i64,
        i64,
    ) = connection.prepare_cached(
        "SELECT coalesce(sum(CASE WHEN r.job_id IS NOT NULL THEN u.overrun_units ELSE 0 END), 0),
                    coalesce(sum(CASE WHEN u.source = 'unobservable' THEN 1 ELSE 0 END), 0),
                    coalesce(sum(u.cost_micros), 0), count(*), count(u.cost_micros)
             FROM job_usage u JOIN jobs j USING(job_id, attempt)
             LEFT JOIN job_api_reservations r USING(job_id, attempt)
             WHERE j.claim_id = ?1")?.query_row(
        [claim.as_ref()],
        |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
            ))
        },
    )?;
    let units = |value: i64, label: &str| {
        u64::try_from(value)
            .map(Units)
            .map_err(|_| StoreError::InvalidData(format!("{label} 為負值或超出範圍")))
    };
    Ok(thala_domain::budget::CostView {
        claim: claim.clone(),
        claim_tokens,
        root_tokens,
        claim_jobs_settled: units(claim_jobs_settled, "claim settled jobs")?,
        api_settled: units(api_settled, "API settled units")?,
        api_overrun: units(api_overrun, "API overrun")?,
        unobserved_jobs: u32::try_from(unobserved_jobs)
            .map_err(|_| StoreError::InvalidData("unobserved job count 超出 u32".into()))?,
        cost_micros: (usage_rows > 0 && usage_rows == priced_rows)
            .then(|| u64::try_from(cost_micros))
            .transpose()
            .map_err(|_| StoreError::InvalidData("usage cost overflow".into()))?,
    })
}

// 逐列借用 JSON，先遇到內容錯誤也讀完其餘欄位，保留 SQLite 錯誤優先的順序。
/// Load installed release manifests in install order.
pub fn load_release_manifests(
    connection: &Connection,
) -> Result<Vec<thala_domain::release::ReleaseManifestRecord>, StoreError> {
    let mut statement = connection.prepare(
        "SELECT manifest_json, binary_sha256 FROM release_records ORDER BY installed_seq, release_id",
    )?;
    let mut rows = statement.query([])?;
    let mut result = Ok(Vec::new());
    while let Some(row) = rows.next()? {
        let json = text_column(row, 0)?;
        let expected = text_column(row, 1)?;
        result = result.and_then(|mut manifests| {
            let manifest: thala_domain::release::ReleaseManifestRecord =
                serde_json::from_slice(json.as_bytes())?;
            if !manifest.binary_sha256.matches_hex(&expected) {
                return Err(StoreError::InvalidData(
                    "release manifest binary_sha256 與索引欄位不一致".into(),
                ));
            }
            manifests.push(manifest);
            Ok(manifests)
        });
    }
    result
}

/// Load release requests, optionally limiting the result to requests not yet processed.
pub fn load_release_requests(
    connection: &Connection,
    pending_only: bool,
) -> Result<Vec<thala_domain::release::ReleaseRequestRecord>, StoreError> {
    let sql = if pending_only {
        "SELECT request_seq, payload_json FROM release_requests
         WHERE processed_unix IS NULL ORDER BY request_seq"
    } else {
        "SELECT request_seq, payload_json FROM release_requests ORDER BY request_seq"
    };
    let mut statement = connection.prepare(sql)?;
    let mut rows = statement.query([])?;
    let mut result = Ok(Vec::new());
    while let Some(row) = rows.next()? {
        let request_seq = row.get::<_, i64>(0)?;
        let payload = text_column(row, 1)?;
        result = result.and_then(|mut requests| {
            let request: thala_domain::release::ReleaseRequestRecord = decode(&payload)?;
            if sqlite_seq_from_record(request.requested_seq)? != request_seq {
                return Err(StoreError::InvalidData(
                    "release request payload sequence 與索引欄位不一致".into(),
                ));
            }
            requests.push(request);
            Ok(requests)
        });
    }
    result
}

/// Load release promotion history.
pub fn load_release_promotions(
    connection: &Connection,
) -> Result<Vec<thala_domain::release::ReleasePromotionRecord>, StoreError> {
    let mut statement = connection.prepare(
        "SELECT promotion_id, from_release, to_release, approved_sha256, origin, state,
                backup_path, backup_sha256, reason, requested_seq, updated_seq
         FROM release_promotions ORDER BY requested_seq, promotion_id",
    )?;
    let mut rows = statement.query([])?;
    let mut result = Ok(Vec::new());
    while let Some(row) = rows.next()? {
        let id = row.get(0)?;
        let from: Option<String> = row.get(1)?;
        let to = row.get(2)?;
        let approved_sha = text_column(row, 3)?;
        let origin = row.get(4)?;
        let state = text_column(row, 5)?;
        let backup = row.get(6)?;
        let backup_sha = optional_text_column(row, 7)?;
        let reason = row.get(8)?;
        let requested = row.get(9)?;
        let updated = row.get(10)?;
        result = result.and_then(|mut promotions| {
            let seq = |value: i64, label: &str| {
                u64::try_from(value)
                    .map(Seq)
                    .map_err(|_| StoreError::InvalidData(format!("{label} 為負值")))
            };
            promotions.push(thala_domain::release::ReleasePromotionRecord {
                id: thala_domain::release::PromotionId(id),
                from: from.map(thala_domain::release::ReleaseId),
                to: thala_domain::release::ReleaseId(to),
                approved_sha256: digest(&approved_sha)?,
                origin,
                state: decode_quoted(&state)?,
                backup,
                backup_sha256: backup_sha.as_deref().map(digest).transpose()?,
                reason,
                requested_seq: seq(requested, "promotion requested sequence")?,
                updated_seq: seq(updated, "promotion updated sequence")?,
            });
            Ok(promotions)
        });
    }
    result
}

/// Healthy promotions after a freeze: (build, effective facts sequence, display unix time).
/// The request id is the daemon's persisted `promotion-<request_seq>` identity. An unlinked
/// promotion has no recorded display time; never substitute its requested or install time.
#[allow(clippy::type_complexity)]
pub fn load_healthy_release_builds(
    connection: &Connection,
    after: Seq,
) -> Result<Vec<(thala_domain::ids::BuildId, Seq, u64)>, StoreError> {
    use thala_domain::release::PromotionStateKind;

    let mut promotions: Vec<_> = load_release_promotions(connection)?
        .into_iter()
        .filter(|promotion| {
            promotion.state == PromotionStateKind::Healthy && promotion.updated_seq > after
        })
        .collect();
    promotions
        .sort_by(|left, right| (left.updated_seq, &left.id).cmp(&(right.updated_seq, &right.id)));
    let manifests = load_release_manifests(connection)?;
    let builtins = load_image_builtin_releases(connection)?;
    let mut times = connection.prepare(
        "SELECT processed_unix FROM release_requests
         WHERE 'promotion-' || request_seq = ?1 AND kind IN ('promote', 'rollback')",
    )?;
    promotions
        .into_iter()
        .map(|promotion| {
            let source_tree = manifests
                .iter()
                .find(|manifest| manifest.release == promotion.to)
                .and_then(|manifest| manifest.source_tree);
            let build = match source_tree {
                Some(build) => build,
                None => {
                    let images: BTreeSet<_> = builtins
                        .iter()
                        .filter(|(_, release, _)| release == &promotion.to)
                        .map(|(image, _, _)| image)
                        .collect();
                    if images.len() != 1 {
                        return Err(StoreError::InvalidData(
                            "healthy release 缺少可判定的 build-id".into(),
                        ));
                    }
                    serde_json::from_value(serde_json::Value::String(
                        images.into_iter().next().expect("one image").clone(),
                    ))?
                }
            };
            let processed: Option<i64> = times
                .query_row([promotion.id.0], |row| row.get(0))
                .optional()?
                .flatten();
            let unix = processed
                .map(|value| m5::unsigned(value, "release processed_unix"))
                .transpose()?
                .unwrap_or(0);
            Ok((build, promotion.updated_seq, unix))
        })
        .collect()
}

/// Load built-in release mappings in the order the image identities were first seen.
pub fn load_image_builtin_releases(
    connection: &Connection,
) -> Result<Vec<(String, thala_domain::release::ReleaseId, Seq)>, StoreError> {
    let mut statement = connection.prepare(
        "SELECT image_build_id, release_id, first_seen_seq
         FROM image_builtin_releases ORDER BY first_seen_seq, image_build_id",
    )?;
    let rows = statement
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    rows.into_iter()
        .map(|(image, release, seq_value)| {
            Ok((
                image,
                thala_domain::release::ReleaseId(release),
                Seq(u64::try_from(seq_value).map_err(|_| {
                    StoreError::InvalidData("image builtin sequence 為負值".into())
                })?),
            ))
        })
        .collect()
}

/// Load image adoption events; the last row is the currently adopted image.
#[allow(clippy::type_complexity)]
pub fn load_image_adoptions(
    connection: &Connection,
) -> Result<
    Vec<(
        Seq,
        String,
        thala_domain::release::ReleaseId,
        Option<String>,
    )>,
    StoreError,
> {
    let mut statement = connection.prepare(
        "SELECT adopted_seq, image_build_id, release_id, promotion_id
         FROM image_adoptions ORDER BY adopted_seq",
    )?;
    let rows = statement
        .query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, Option<String>>(3)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    rows.into_iter()
        .map(|(seq_value, image, release, promotion)| {
            Ok((
                Seq(u64::try_from(seq_value).map_err(|_| {
                    StoreError::InvalidData("image adoption sequence 為負值".into())
                })?),
                image,
                thala_domain::release::ReleaseId(release),
                promotion,
            ))
        })
        .collect()
}

/// Load one merge intent by Git operation id.
pub fn load_merge_intent(
    connection: &Connection,
    operation: &OperationId,
) -> Result<Option<thala_domain::merge_queue::MergeIntentRecord>, StoreError> {
    let row: Option<(String, String, String, String, i64)> = connection
        .query_row(
            "SELECT planned_commit, planned_tree, expected_old, strategy, created_seq
             FROM merge_intents WHERE operation_id = ?1",
            [operation.as_ref()],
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
        .optional()?;
    row.map(|(commit, tree, old, strategy, created)| {
        Ok(thala_domain::merge_queue::MergeIntentRecord {
            operation: operation.clone(),
            planned_commit: CommitId::from(commit),
            planned_tree: TreeId::from(tree),
            expected_old: CommitId::from(old),
            strategy: decode_quoted(&strategy)?,
            created_seq: Seq(u64::try_from(created)
                .map_err(|_| StoreError::InvalidData("merge intent sequence 為負值".into()))?),
        })
    })
    .transpose()
}

/// Load ship refs, optionally excluding refs already recycled.
pub fn load_ship_refs(
    connection: &Connection,
    active_only: bool,
) -> Result<Vec<thala_domain::ship_candidate::ShipRefRecord>, StoreError> {
    let sql = if active_only {
        "SELECT ship_candidate_id, claim_id, ref_name, created_seq, recycled_seq
         FROM ship_refs WHERE recycled_seq IS NULL ORDER BY created_seq, ship_candidate_id"
    } else {
        "SELECT ship_candidate_id, claim_id, ref_name, created_seq, recycled_seq
         FROM ship_refs ORDER BY created_seq, ship_candidate_id"
    };
    let mut statement = connection.prepare(sql)?;
    let rows = statement
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, i64>(3)?,
                row.get::<_, Option<i64>>(4)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    rows.into_iter()
        .map(|(candidate, claim, reference, created, recycled)| {
            let seq = |value: i64, label: &str| {
                u64::try_from(value)
                    .map(Seq)
                    .map_err(|_| StoreError::InvalidData(format!("{label} 為負值")))
            };
            Ok(thala_domain::ship_candidate::ShipRefRecord {
                ship_candidate: ShipCandidateId::from(candidate),
                claim: ClaimId::from(claim),
                reference,
                created_seq: seq(created, "ship ref created sequence")?,
                recycled_seq: recycled
                    .map(|value| seq(value, "ship ref recycled sequence"))
                    .transpose()?,
            })
        })
        .collect()
}

/// Load ETag state for one forge key.
pub fn load_forge_etag(
    connection: &Connection,
    key: &thala_domain::forge::ForgeObjectKey,
) -> Result<Option<thala_domain::forge::ForgeEtagRecord>, StoreError> {
    let row: Option<(Option<String>, String, i64)> = connection
        .query_row(
            "SELECT etag, last_response, fetched_unix FROM forge_etags WHERE object_key = ?1",
            [key.0.as_str()],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?;
    row.map(|(etag, response, fetched)| {
        Ok(thala_domain::forge::ForgeEtagRecord {
            key: key.clone(),
            etag,
            last_response: decode(&response)?,
            fetched_unix: u64::try_from(fetched)
                .map_err(|_| StoreError::InvalidData("forge fetched time 為負值".into()))?,
        })
    })
    .transpose()
}

/// Load every remembered forge ETag so the daemon can schedule bounded periodic refreshes.
pub fn load_forge_etags(
    connection: &Connection,
) -> Result<Vec<thala_domain::forge::ForgeEtagRecord>, StoreError> {
    let mut statement = connection.prepare(
        "SELECT object_key, etag, last_response, fetched_unix FROM forge_etags ORDER BY object_key",
    )?;
    let rows = statement
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, Option<String>>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, i64>(3)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    rows.into_iter()
        .map(|(key, etag, response, fetched)| {
            Ok(thala_domain::forge::ForgeEtagRecord {
                key: thala_domain::forge::ForgeObjectKey(key),
                etag,
                last_response: decode(&response)?,
                fetched_unix: u64::try_from(fetched)
                    .map_err(|_| StoreError::InvalidData("forge fetched time 為負值".into()))?,
            })
        })
        .collect()
}

/// Derive PR dependencies from successful PR operations on nonterminal claims. Coalesced refresh
/// requests have only one owner and therefore cannot represent all claims referencing a PR.
pub fn load_active_forge_dependency_keys(
    connection: &Connection,
    repo_slug: &str,
) -> Result<Vec<thala_domain::forge::ForgeObjectKey>, StoreError> {
    crate::forge::load_active_forge_dependency_keys(connection, repo_slug, None)
}

/// Whether an ETag's linked snapshot still decodes and satisfies its immutable identity.
/// A stale ETag with no valid body is never safe for an `If-None-Match` request.
pub fn forge_etag_has_valid_snapshot(
    connection: &Connection,
    key: &thala_domain::forge::ForgeObjectKey,
) -> Result<bool, StoreError> {
    let snapshot_id: Option<Option<String>> = connection
        .query_row(
            "SELECT snapshot_id FROM forge_etags WHERE object_key = ?1",
            [key.0.as_str()],
            |row| row.get(0),
        )
        .optional()?;
    Ok(snapshot_id
        .flatten()
        .is_some_and(|id| load_snapshot(connection, &SnapshotId::from(id)).is_ok()))
}

/// Load pending forge refresh requests in FIFO order.
pub fn load_forge_refresh_requests(
    connection: &Connection,
    pending_only: bool,
) -> Result<Vec<thala_domain::forge::ForgeRefreshIntent>, StoreError> {
    let sql = if pending_only {
        "SELECT object_key, reason, claim_id, requested_seq FROM forge_refresh_requests
         WHERE served_seq IS NULL ORDER BY requested_seq, request_id"
    } else {
        "SELECT object_key, reason, claim_id, requested_seq FROM forge_refresh_requests
         ORDER BY requested_seq, request_id"
    };
    let mut statement = connection.prepare(sql)?;
    let rows = statement
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Option<String>>(2)?,
                row.get::<_, i64>(3)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    rows.into_iter()
        .map(|(key, reason, claim, requested)| {
            Ok(thala_domain::forge::ForgeRefreshIntent {
                key: thala_domain::forge::ForgeObjectKey(key),
                reason: decode_quoted(&reason)?,
                claim: claim.map(ClaimId::from),
                requested_seq: Seq(u64::try_from(requested).map_err(|_| {
                    StoreError::InvalidData("forge request sequence 為負值".into())
                })?),
            })
        })
        .collect()
}

/// Rebuild the current hourly forge budget window without charging a request.
pub fn load_external_api_budget(
    connection: &Connection,
    now_unix: u64,
    limit_requests: u32,
    window_secs: u64,
) -> Result<thala_domain::forge::ExternalApiBudgetFacts, StoreError> {
    if window_secs == 0 {
        return Err(StoreError::InvalidData("forge API window 不可為 0".into()));
    }
    let start = now_unix / window_secs * window_secs;
    let row: Option<(i64, i64, Option<i64>, i64)> = connection
        .query_row(
            "SELECT window_start_unix, requests, backoff_until_unix, consecutive_failures
             FROM forge_api_windows ORDER BY window_start_unix DESC LIMIT 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .optional()?;
    let Some((stored_start, requests, backoff, failures)) = row else {
        return Ok(thala_domain::forge::ExternalApiBudgetFacts {
            window_start_unix: start,
            window_secs,
            limit_requests,
            used_requests: 0,
            backoff_until_unix: None,
            consecutive_failures: 0,
        });
    };
    let same_window = u64::try_from(stored_start)
        .map_err(|_| StoreError::InvalidData("forge window start 為負值".into()))?
        == start;
    Ok(thala_domain::forge::ExternalApiBudgetFacts {
        window_start_unix: start,
        window_secs,
        limit_requests,
        used_requests: if same_window {
            u32::try_from(requests)
                .map_err(|_| StoreError::InvalidData("forge request count 超出 u32".into()))?
        } else {
            0
        },
        backoff_until_unix: backoff
            .map(|value| {
                u64::try_from(value)
                    .map_err(|_| StoreError::InvalidData("forge backoff 為負值".into()))
            })
            .transpose()?,
        consecutive_failures: u32::try_from(failures)
            .map_err(|_| StoreError::InvalidData("forge failure count 超出 u32".into()))?,
    })
}

fn sqlite_seq_from_record(seq: Seq) -> Result<i64, StoreError> {
    i64::try_from(seq.0)
        .map_err(|_| StoreError::InvalidData("sequence 超出 SQLite INTEGER 範圍".into()))
}

// ---- §4.13 同步清單 10、§10.3 第 5 點：judgment provider／shadow 的讀取（WP3）----

// 只排序列號，在同一份 SQLite snapshot 逐筆解碼。先檢查所有欄位型別，
// 保留整批讀取時 SQLite 錯誤優先於內容錯誤的順序。
fn visit_shadow_input_rows(
    connection: &Connection,
    mut rows: rusqlite::Rows<'_>,
    visit: &mut dyn FnMut(thala_domain::capability::ShadowInputRecord),
) -> Result<(), StoreError> {
    let mut detail = connection.prepare_cached(
        "SELECT i.shadow_id, i.claim_id, i.job_id, i.attempt, i.request_json, i.request_digest,
                i.actual_json, i.feature_schema_revision, i.recorded_unix, i.recorded_seq
         FROM judgment_shadow_inputs i WHERE i.rowid = ?1",
    )?;
    let mut result = Ok(());
    while let Some(key) = rows.next()? {
        let mut input = detail.query([key.get::<_, i64>(0)?])?;
        let row = input.next()?.ok_or(rusqlite::Error::QueryReturnedNoRows)?;
        visit_shadow_input_row(row, visit, &mut result)?;
    }
    result
}

fn visit_shadow_input_row(
    row: &Row<'_>,
    visit: &mut dyn FnMut(thala_domain::capability::ShadowInputRecord),
    result: &mut Result<(), StoreError>,
) -> rusqlite::Result<()> {
    let id = row.get(0)?;
    let claim: String = row.get(1)?;
    let job: Option<String> = row.get(2)?;
    let attempt = row.get(3)?;
    let request = text_column(row, 4)?;
    let digest_text = text_column(row, 5)?;
    let actual = text_column(row, 6)?;
    let revision = row.get(7)?;
    let unix: i64 = row.get(8)?;
    let recorded = row.get(9)?;
    if result.is_ok() {
        let input = || {
            Ok(thala_domain::capability::ShadowInputRecord {
                id,
                claim: ClaimId::from(claim),
                job: match (job, attempt) {
                    (Some(job), Some(attempt)) => Some(JobRef {
                        job: JobId::from(job),
                        attempt,
                    }),
                    _ => None,
                },
                request: decode(&request)?,
                request_digest: digest(&digest_text)?,
                actual: decode(&actual)?,
                feature_schema_revision: revision,
                recorded_unix: u64::try_from(unix)
                    .map_err(|_| StoreError::InvalidData("recorded_unix 為負值".into()))?,
                recorded_seq: seq(recorded)?,
            })
        };
        *result = input().map(visit);
    }
    Ok(())
}

/// 檢查逾期時不用保留全部輸入的順序。需要寫回的項目由呼叫端依序號與識別碼排列。
/// 上限可能截斷資料時仍先排序再取前幾筆。失敗時應丟棄已收集的資料。
pub fn visit_unconverged_shadow_inputs_unordered(
    connection: &Connection,
    provider_id: &str,
    limit: u32,
    visit: &mut dyn FnMut(thala_domain::capability::ShadowInputRecord),
) -> Result<(), StoreError> {
    let mut statement = connection.prepare_cached(
        "SELECT i.shadow_id, i.claim_id, i.job_id, i.attempt, i.request_json, i.request_digest,
                i.actual_json, i.feature_schema_revision, i.recorded_unix, i.recorded_seq
         FROM judgment_shadow_inputs i
         LEFT JOIN judgment_shadow_results r ON r.shadow_id = i.shadow_id AND r.provider_id = ?1
         WHERE r.shadow_id IS NULL",
    )?;
    let mut rows = statement.query([provider_id])?;
    let Some(first) = rows.next()? else {
        return Ok(());
    };
    // 第一筆已固定讀取的 snapshot。無法確認時保留有序查詢。
    if !crate::connection::main_reads_are_isolated(connection).unwrap_or(false)
        || !connection
            .query_row("SELECT count(*) FROM judgment_shadow_inputs", [], |r| {
                r.get::<_, i64>(0)
            })
            .is_ok_and(|count| count <= i64::from(limit))
    {
        return visit_unconverged_shadow_inputs(connection, provider_id, limit, visit);
    }
    let mut result = Ok(());
    visit_shadow_input_row(first, visit, &mut result)?;
    while let Some(row) = rows.next()? {
        visit_shadow_input_row(row, visit, &mut result)?;
    }
    result
}

/// 全部 shadow 輸入（依 recorded_seq）。
pub fn load_shadow_inputs(
    connection: &Connection,
) -> Result<Vec<thala_domain::capability::ShadowInputRecord>, StoreError> {
    let mut inputs = Vec::new();
    visit_shadow_inputs(connection, &mut |input| inputs.push(input))?;
    Ok(inputs)
}

/// 依 recorded_seq 先後逐項驗證，含呼叫端不保留的輸入。失敗時應丟棄先前收到的資料。
pub fn visit_shadow_inputs(
    connection: &Connection,
    visit: &mut dyn FnMut(thala_domain::capability::ShadowInputRecord),
) -> Result<(), StoreError> {
    let mut statement = connection.prepare_cached(
        "SELECT i.rowid FROM judgment_shadow_inputs i ORDER BY i.recorded_seq, i.shadow_id",
    )?;
    let rows = statement.query([])?;
    visit_shadow_input_rows(connection, rows, visit)
}

/// 同步清單 10 ③：provider 尚未收斂的輸入（`judgment_shadow_inputs` 左接該 provider 的 `judgment_shadow_results`
/// 為空者），依 recorded_seq 由舊到新，最多 `limit` 列。
pub fn load_unconverged_shadow_inputs(
    connection: &Connection,
    provider_id: &str,
    limit: u32,
) -> Result<Vec<thala_domain::capability::ShadowInputRecord>, StoreError> {
    let mut inputs = Vec::new();
    visit_unconverged_shadow_inputs(connection, provider_id, limit, &mut |input| {
        inputs.push(input)
    })?;
    Ok(inputs)
}

/// 依 recorded_seq 逐筆驗證，包含呼叫端不需要保留的輸入。讀取失敗時應丟棄已收集的資料。
pub fn visit_unconverged_shadow_inputs(
    connection: &Connection,
    provider_id: &str,
    limit: u32,
    visit: &mut dyn FnMut(thala_domain::capability::ShadowInputRecord),
) -> Result<(), StoreError> {
    let mut statement = connection.prepare_cached(
        "SELECT i.rowid FROM judgment_shadow_inputs i
         LEFT JOIN judgment_shadow_results r ON r.shadow_id = i.shadow_id AND r.provider_id = ?1
         WHERE r.shadow_id IS NULL ORDER BY i.recorded_seq, i.shadow_id LIMIT ?2",
    )?;
    let rows = statement.query(params![provider_id, limit])?;
    visit_shadow_input_rows(connection, rows, visit)
}

/// F-JPV10：下一次連網嘗試的 attempt＝該 (shadow, provider) 已有連網列（attempt ≥ 1）數＋1。
pub fn next_judgment_attempt(
    connection: &Connection,
    shadow: &str,
    provider_id: &str,
) -> Result<u32, StoreError> {
    let count: i64 = connection.query_row(
        "SELECT count(*) FROM judgment_provider_calls WHERE shadow_id = ?1 AND provider_id = ?2 AND attempt >= 1",
        params![shadow, provider_id],
        |row| row.get(0),
    )?;
    u32::try_from(count + 1).map_err(|_| StoreError::InvalidData("attempt 溢位".into()))
}

/// UTC 日曆月起點（毫秒）。
fn utc_month_start_ms(now_unix_ms: u64) -> u64 {
    let days = i64::try_from(now_unix_ms / 86_400_000).unwrap_or(i64::MAX);
    // Howard Hinnant 的 civil_from_days／days_from_civil（proleptic Gregorian）。
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    let (y, m) = if month <= 2 {
        (year - 1, month + 9)
    } else {
        (year, month - 3)
    };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let doy = (153 * m + 2) / 5;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let first = era * 146_097 + doe - 719_468;
    u64::try_from(first).unwrap_or(0) * 86_400_000
}

/// 同步清單 10 ⑥：(最近一小時 attempt ≥ 1 的列數, 本 UTC 月 `cost_micros` 合計)，供 `provider_call_allowed`。
pub fn judgment_provider_usage(
    connection: &Connection,
    provider_id: &str,
    now_unix_ms: u64,
) -> Result<(u32, u64), StoreError> {
    let hour_ago = i64::try_from(now_unix_ms.saturating_sub(3_600_000)).unwrap_or(i64::MAX);
    let month_start = i64::try_from(utc_month_start_ms(now_unix_ms)).unwrap_or(i64::MAX);
    // SQLite 的型別錯誤會附上欄名，保留原查詢文字。重用陳述式，每次仍讀取兩個時間區間。
    let mut statement = connection.prepare_cached(
        "SELECT
           (SELECT count(*) FROM judgment_provider_calls WHERE provider_id = ?1 AND attempt >= 1 AND started_unix_ms >= ?2),
           (SELECT coalesce(sum(cost_micros), 0) FROM judgment_provider_calls WHERE provider_id = ?1 AND started_unix_ms >= ?3)",
    )?;
    let (calls, cost): (i64, i64) = statement
        .query_row(params![provider_id, hour_ago, month_start], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })?;
    Ok((
        u32::try_from(calls).unwrap_or(u32::MAX),
        u64::try_from(cost).unwrap_or(0),
    ))
}

/// 全部 provider 呼叫列（依 recorded_seq）。
pub fn load_judgment_provider_calls(
    connection: &Connection,
) -> Result<Vec<thala_domain::judgment_provider::JudgmentProviderCallRecord>, StoreError> {
    let mut calls = Vec::new();
    visit_judgment_provider_calls(connection, &mut |call| calls.push(call))?;
    Ok(calls)
}

/// 依 recorded_seq 逐筆驗證呼叫紀錄。讀取失敗時應丟棄已收集的資料。
pub fn visit_judgment_provider_calls(
    connection: &Connection,
    visit: &mut dyn FnMut(thala_domain::judgment_provider::JudgmentProviderCallRecord),
) -> Result<(), StoreError> {
    visit_provider_calls(connection, None, true, visit)
}

/// 只讀該組輸入和 provider 的紀錄，依 recorded_seq、call_id 排序。
pub fn load_judgment_calls_for_shadow(
    connection: &Connection,
    shadow: &str,
    provider_id: &str,
) -> Result<Vec<thala_domain::judgment_provider::JudgmentProviderCallRecord>, StoreError> {
    let mut calls = Vec::new();
    visit_provider_calls(connection, Some((shadow, provider_id)), true, &mut |call| {
        calls.push(call)
    })?;
    Ok(calls)
}

/// 找出曾有呼叫的 provider。集合不依賴呼叫順序，但仍須檢查全部紀錄。
pub fn load_judgment_provider_ids(connection: &Connection) -> Result<BTreeSet<String>, StoreError> {
    let mut ids = BTreeSet::new();
    visit_provider_calls(connection, None, false, &mut |call| {
        ids.insert(call.provider_id);
    })?;
    Ok(ids)
}

// 這些列舉在 SQLite 儲存的是已解碼的字串，直接交給 serde 核對。
fn decode_tag<T: serde::de::DeserializeOwned>(tag: &str) -> Result<T, serde_json::Error> {
    T::deserialize(serde::de::value::StrDeserializer::new(tag))
}

fn visit_provider_calls(
    connection: &Connection,
    key: Option<(&str, &str)>,
    ordered: bool,
    visit: &mut dyn FnMut(thala_domain::judgment_provider::JudgmentProviderCallRecord),
) -> Result<(), StoreError> {
    let order = if ordered {
        "ORDER BY recorded_seq, call_id"
    } else {
        ""
    };
    let selection = if key.is_some() {
        "WHERE shadow_id = ?1 AND provider_id = ?2"
    } else {
        ""
    };
    let mut statement = connection.prepare_cached(&format!(
        "SELECT call_id, provider_id, provider_kind, shadow_id, attempt, outcome, http_status, started_unix_ms,
                finished_unix_ms, local_addr, proxy_event_id, endpoint_host, model, input_tokens, output_tokens,
                cost_micros, cost_estimated, deferral, recorded_seq
         FROM judgment_provider_calls {selection} {order}"
    ))?;
    let mut rows = match key {
        Some(pair) => statement.query(pair),
        None => statement.query([]),
    }?;
    while let Some(row) = rows.next()? {
        let call_id = row.get(0)?;
        let provider_id = row.get(1)?;
        let kind = text_column(row, 2)?;
        let shadow = row.get(3)?;
        let outcome = text_column(row, 5)?;
        let endpoint_host = row.get(11)?;
        let model = row.get(12)?;
        let attempt = row.get(4)?;
        let http_status = row.get(6)?;
        let started = row.get(7)?;
        let finished = row.get(8)?;
        let cost = row.get(15)?;
        let estimated: i64 = row.get(16)?;
        let recorded = row.get(18)?;
        let local_addr = row.get(9)?;
        let proxy_event = row.get(10)?;
        let deferral = optional_text_column(row, 17)?;
        let input: Option<i64> = row.get(13)?;
        let output: Option<i64> = row.get(14)?;
        let nonneg = |value: i64| {
            u64::try_from(value)
                .map_err(|_| StoreError::InvalidData("provider 呼叫數值為負".into()))
        };
        visit(
            thala_domain::judgment_provider::JudgmentProviderCallRecord {
                call_id,
                provider_id,
                kind: decode_tag(&kind)?,
                shadow,
                attempt,
                outcome: decode_tag(&outcome)?,
                http_status,
                started_unix_ms: nonneg(started)?,
                finished_unix_ms: nonneg(finished)?,
                local_addr,
                proxy_event,
                endpoint_host,
                model,
                input_tokens: input.map(nonneg).transpose()?,
                output_tokens: output.map(nonneg).transpose()?,
                cost_micros: nonneg(cost)?,
                cost_estimated: estimated == 1,
                deferral: deferral.as_deref().map(decode_tag).transpose()?,
                recorded_seq: seq(recorded)?,
            },
        );
    }
    Ok(())
}

/// 全部代理事件（依 recorded_seq）。
pub fn load_judgment_proxy_events(
    connection: &Connection,
) -> Result<Vec<thala_domain::judgment_provider::JudgmentProxyEventRecord>, StoreError> {
    collect_judgment_proxy_events(connection)
}

/// 逐列核對同一份代理紀錄。判定外連只保留比對時窗與端點所需的欄位。
pub fn load_judgment_proxy_evidence(
    connection: &Connection,
) -> Result<thala_domain::trial::JudgmentProxyFacts, StoreError> {
    collect_judgment_proxy_events(connection)
}

const PROXY_EVENTS: &str = "SELECT event_id, peer_addr, peer_uid, target, refusal, upstream_local_addr, upstream_remote_addr,
                opened_unix_ms, closed_unix_ms, bytes_up, bytes_down, recorded_seq
         FROM judgment_proxy_events";

fn collect_judgment_proxy_events<
    T: FromIterator<thala_domain::judgment_provider::JudgmentProxyEventRecord>,
>(
    connection: &Connection,
) -> Result<T, StoreError> {
    let mut statement =
        connection.prepare(&format!("{PROXY_EVENTS} ORDER BY recorded_seq, event_id"))?;
    let rows = statement.query_and_then([], judgment_proxy_event)?;
    rows.collect()
}

/// 不排序，適合只核對符合的數量與唯一一筆內容。錯誤時須丟棄部分結果。
pub fn visit_judgment_proxy_events_unordered(
    connection: &Connection,
    visit: &mut dyn FnMut(thala_domain::judgment_provider::JudgmentProxyEventRecord),
) -> Result<(), StoreError> {
    let mut statement = connection.prepare(PROXY_EVENTS)?;
    for row in statement.query_and_then([], judgment_proxy_event)? {
        visit(row?);
    }
    Ok(())
}

fn judgment_proxy_event(
    row: &Row<'_>,
) -> Result<thala_domain::judgment_provider::JudgmentProxyEventRecord, StoreError> {
    use thala_domain::judgment_provider::JudgmentProxyRefusalReason as Refusal;
    let event_id = row.get(0)?;
    let peer_addr = row.get(1)?;
    let peer_uid: Option<u32> = row.get(2)?;
    let target: Option<String> = row.get(3)?;
    let refusal: Option<String> = row.get(4)?;
    let upstream_local = row.get(5)?;
    let upstream_remote = row.get(6)?;
    let opened = row.get(7)?;
    let closed = row.get(8)?;
    let up = row.get(9)?;
    let down = row.get(10)?;
    let recorded = row.get(11)?;
    let nonneg = |value: i64| {
        u64::try_from(value).map_err(|_| StoreError::InvalidData("代理事件數值為負".into()))
    };
    let refusal = match refusal.as_deref() {
        None => None,
        Some("peer_uid_not_allowed") => Some(Refusal::PeerUidNotAllowed {
            uid: peer_uid.unwrap_or_default(),
        }),
        Some("port_not_allowed") => Some(Refusal::PortNotAllowed {
            port: target
                .as_deref()
                .and_then(|target| target.rsplit_once(':'))
                .and_then(|(_, port)| port.parse().ok())
                .unwrap_or_default(),
        }),
        Some(other) => Some(serde_json::from_value(serde_json::Value::String(
            other.to_owned(),
        ))?),
    };
    Ok(thala_domain::judgment_provider::JudgmentProxyEventRecord {
        event_id,
        peer_addr,
        peer_uid,
        target,
        refusal,
        upstream_local_addr: upstream_local,
        upstream_remote_addr: upstream_remote,
        opened_unix_ms: nonneg(opened)?,
        closed_unix_ms: nonneg(closed)?,
        bytes_up: nonneg(up)?,
        bytes_down: nonneg(down)?,
        recorded_seq: seq(recorded)?,
    })
}

/// 試跑期間 `judgment_provider_calls.cost_micros` 合計（報表 `judgment_provider_cost_micros`）。
pub fn judgment_provider_cost_total(connection: &Connection) -> Result<u64, StoreError> {
    let total: i64 = connection.query_row(
        "SELECT coalesce(sum(cost_micros), 0) FROM judgment_provider_calls",
        [],
        |row| row.get(0),
    )?;
    Ok(u64::try_from(total).unwrap_or(0))
}

/// §10.3 第 5 點 `thala shadow audit`：每個 shadow 決策點一列。`decisions_total`：AgentModelSelection＝派工
/// （jobs）數、SizingAndUsageForecast＝claim 數、ModelCapabilityEvidence＝review_quality 列數、
/// CostControlOptionEvaluation＝輸入數（多候選派工的次數不入庫）。`inputs_dropped` 與 `pending_by_deferral`
/// 是 worker 的記憶體計數，store 無從得知，回 0／空，由呼叫端合併。不含任何「採用」欄位。
pub fn load_shadow_audit(
    connection: &Connection,
) -> Result<Vec<thala_domain::capability::ShadowAuditView>, StoreError> {
    load_shadow_audit_with_scope(connection, "")
}

/// Report-only scoped audit. The global reader remains the pending safety authority.
pub fn load_shadow_audit_for_freeze(
    connection: &Connection,
    freeze: &thala_domain::digest::Digest,
) -> Result<Vec<thala_domain::capability::ShadowAuditView>, StoreError> {
    load_shadow_audit_with_scope(connection, &measurement_scope_cte(freeze))
}

fn load_shadow_audit_with_scope(
    connection: &Connection,
    scope: &str,
) -> Result<Vec<thala_domain::capability::ShadowAuditView>, StoreError> {
    use thala_domain::judgment::JudgmentPoint;
    use thala_domain::judgment_provider::{JudgmentCallDeferralReason, JudgmentCallOutcomeKind};
    // 在同一份資料庫 snapshot 上，左連接的空列恰好對應未收到任何結果的輸入。
    // 自動提交時各查詢之間可能有其他寫入，保留分開計數的方式。
    let same_snapshot = !connection.is_autocommit()
        && crate::connection::main_reads_are_isolated(connection).unwrap_or(false);
    let count = |sql: &str, point: &str| -> Result<u32, StoreError> {
        let value: i64 =
            connection.query_row(&format!("{scope}{sql}"), [point], |row| row.get(0))?;
        Ok(u32::try_from(value).unwrap_or(u32::MAX))
    };
    let prepare = |sql: &str| connection.prepare(&format!("{scope}{sql}"));
    let mut views = Vec::new();
    for point in [
        JudgmentPoint::SizingAndUsageForecast,
        JudgmentPoint::AgentModelSelection,
        JudgmentPoint::CostControlOptionEvaluation,
        JudgmentPoint::ModelCapabilityEvidence,
    ] {
        let tag = match serde_json::to_value(point)? {
            serde_json::Value::String(tag) => tag,
            _ => return Err(StoreError::InvalidData("judgment point 標籤錯誤".into())),
        };
        let inputs = count(
            "SELECT count(*) FROM judgment_shadow_inputs WHERE point = ?1",
            &tag,
        )?;
        let decisions_total = match point {
            JudgmentPoint::AgentModelSelection => {
                count("SELECT count(*) FROM jobs WHERE ?1 IS NOT NULL", &tag)?
            }
            JudgmentPoint::SizingAndUsageForecast => {
                count("SELECT count(*) FROM claims WHERE ?1 IS NOT NULL", &tag)?
            }
            JudgmentPoint::ModelCapabilityEvidence => count(
                "SELECT count(*) FROM review_quality WHERE ?1 IS NOT NULL",
                &tag,
            )?,
            _ => inputs,
        };
        let [results, agreements, disagreements, unavailable, pending] = if same_snapshot {
            prepare(
                "SELECT count(r.shadow_id), count(*) FILTER (WHERE r.agrees = 1),
                    count(*) FILTER (WHERE r.agrees = 0),
                    count(*) FILTER (WHERE r.reply_kind <> 'answer'),
                    count(*) FILTER (WHERE r.shadow_id IS NULL)
                 FROM judgment_shadow_inputs i LEFT JOIN judgment_shadow_results r USING(shadow_id)
                 WHERE i.point = ?1",
            )?
            .query_row([&tag], |row| {
                let counts: [i64; 5] = [
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ];
                Ok(counts.map(|n| u32::try_from(n).unwrap_or(u32::MAX)))
            })?
        } else {
            let results = |suffix: &str| {
                count(&format!("SELECT count(*) FROM judgment_shadow_results r JOIN judgment_shadow_inputs i USING(shadow_id)
                     WHERE i.point = ?1{suffix}"), &tag)
            };
            [
                results("")?,
                results(" AND r.agrees = 1")?,
                results(" AND r.agrees = 0")?,
                results(" AND r.reply_kind <> 'answer'")?,
                count(
                    "SELECT count(*) FROM judgment_shadow_inputs i WHERE i.point = ?1
                       AND NOT EXISTS (SELECT 1 FROM judgment_shadow_results r WHERE r.shadow_id = i.shadow_id)",
                    &tag,
                )?,
            ]
        };
        let mut missing_results: BTreeMap<JudgmentCallOutcomeKind, u32> = BTreeMap::new();
        let mut expired_by_deferral: BTreeMap<JudgmentCallDeferralReason, u32> = BTreeMap::new();
        let mut statement = prepare(
            "SELECT c.outcome, c.deferral FROM judgment_shadow_results r
             JOIN judgment_shadow_inputs i USING(shadow_id) JOIN judgment_provider_calls c ON c.call_id = r.final_call_id
             WHERE i.point = ?1 AND r.reply_kind <> 'answer'",
        )?;
        let mut rows = statement.query([&tag])?;
        while let Some(row) = rows.next()? {
            let outcome = text_column(row, 0)?;
            let deferral = optional_text_column(row, 1)?;
            *missing_results.entry(decode_tag(&outcome)?).or_default() += 1;
            if let Some(deferral) = deferral {
                *expired_by_deferral
                    .entry(decode_tag(&deferral)?)
                    .or_default() += 1;
            }
        }
        drop(rows);
        drop(statement);
        let (calls, cost): (i64, i64) = connection.query_row(
            &format!("{scope}SELECT count(*) FILTER (WHERE c.attempt >= 1), coalesce(sum(c.cost_micros), 0)
             FROM judgment_provider_calls c JOIN judgment_shadow_inputs i USING(shadow_id) WHERE i.point = ?1"),
            [&tag],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        let mut statement = prepare(
            "SELECT DISTINCT r.qualification_json FROM judgment_shadow_results r
             JOIN judgment_shadow_inputs i USING(shadow_id) WHERE i.point = ?1 ORDER BY 1",
        )?;
        let keys = statement
            .query_map([&tag], |row| row.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        drop(statement);
        views.push(thala_domain::capability::ShadowAuditView {
            point,
            decisions_total,
            inputs_recorded: inputs,
            missing_inputs: decisions_total.saturating_sub(inputs),
            results_recorded: results,
            agreements,
            disagreements,
            unavailable,
            missing_results,
            pending_results: pending,
            pending_by_deferral: BTreeMap::new(),
            inputs_dropped: 0,
            expired_by_deferral,
            provider_calls: u32::try_from(calls).unwrap_or(u32::MAX),
            provider_cost_micros: u64::try_from(cost).unwrap_or(0),
            qualification_keys: keys
                .iter()
                .map(|key| decode::<QualificationKey>(key))
                .collect::<Result<Vec<_>, _>>()?,
        });
    }
    Ok(views)
}

/// A query-local projection; never changes the SQLite schema or connection state.
pub fn measurement_scope_cte(freeze: &thala_domain::digest::Digest) -> String {
    format!("WITH claims AS (SELECT c.* FROM main.claims c JOIN main.authorization a ON a.claim_id=c.claim_id
        AND a.version=(SELECT max(version) FROM main.authorization WHERE claim_id=c.claim_id)
        WHERE json_extract(a.content_json, '$.measurement_freeze')='{freeze}'),
        jobs AS (SELECT j.* FROM main.jobs j JOIN claims c USING(claim_id)),
        review_quality AS (SELECT q.* FROM main.review_quality q JOIN claims c USING(claim_id)),
        judgment_shadow_inputs AS (SELECT i.* FROM main.judgment_shadow_inputs i JOIN claims c USING(claim_id)),
        judgment_provider_calls AS (SELECT p.* FROM main.judgment_provider_calls p JOIN judgment_shadow_inputs i USING(shadow_id)) ")
}

pub fn judgment_provider_cost_for_freeze(
    connection: &Connection,
    freeze: &thala_domain::digest::Digest,
) -> Result<u64, StoreError> {
    let sql = format!(
        "{} SELECT coalesce(sum(cost_micros),0) FROM judgment_provider_calls",
        measurement_scope_cte(freeze)
    );
    let total: i64 = connection.query_row(&sql, [], |row| row.get(0))?;
    Ok(u64::try_from(total).unwrap_or(0))
}

/// 讀取單一 planner attempt 的輸出診斷路徑。
pub fn planner_output_diagnostic(
    connection: &Connection,
    job: &JobRef,
) -> Result<Option<String>, StoreError> {
    Ok(connection
        .query_row(
            "SELECT path FROM planner_output_diagnostics WHERE job_id = ?1 AND attempt = ?2",
            params![job.job.as_ref(), job.attempt],
            |row| row.get(0),
        )
        .optional()?)
}

/// 讀取指定 stage 最新已收取 planner attempt 的診斷；若該次沒有診斷則回傳 None。
pub fn latest_planner_output_diagnostic(
    connection: &Connection,
    claim: &ClaimId,
    stage: &StageId,
) -> Result<Option<String>, StoreError> {
    Ok(connection.query_row(
        "SELECT d.path FROM jobs j JOIN job_results r ON r.job_id = j.job_id AND r.attempt = j.attempt LEFT JOIN planner_output_diagnostics d ON d.job_id = j.job_id AND d.attempt = j.attempt WHERE j.claim_id = ?1 AND j.stage_id = ?2 AND j.persona = 'planner' AND j.terminal_collected = 1 ORDER BY r.result_seq DESC LIMIT 1",
        params![claim.as_ref(), stage.as_ref()], |row| row.get::<_, Option<String>>(0),
    ).optional()?.flatten())
}

#[cfg(test)]
mod tests {
    #[test]
    fn uid_history_checks_later_sqlite_errors_before_invalid_ids() {
        use super::{load_uid_leases, StoreError};
        let db = rusqlite::Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE uid_leases(lease_id,pool,uid,gid,job_id,attempt,
                 leased_seq,processes_cleared_seq,released_seq);
             INSERT INTO uid_leases VALUES
                 ('b','builder',3,4,'job',2,5,NULL,NULL),
                 ('a','candidate_test',1,2,'job',1,5,6,7);",
        )
        .unwrap();
        let leases = load_uid_leases(&db, true).unwrap();
        assert_eq!(leases.len(), 2);
        assert_eq!(leases[0].id.0, "a");
        assert_eq!(leases[0].processes_cleared_seq, Some(super::Seq(6)));
        assert_eq!(leases[0].released_seq, Some(super::Seq(7)));
        assert_eq!(load_uid_leases(&db, false).unwrap(), leases[1..]);
        db.execute("UPDATE uid_leases SET uid=-1 WHERE lease_id='a'", [])
            .unwrap();
        assert!(matches!(load_uid_leases(&db, true),
            Err(StoreError::InvalidData(message)) if message=="UID lease uid 超出 u32"));
        assert_eq!(load_uid_leases(&db, false).unwrap(), leases[1..]);
        db.execute(
            "UPDATE uid_leases SET pool=CAST(X'FF' AS TEXT) WHERE lease_id='b'",
            [],
        )
        .unwrap();
        assert!(matches!(
            load_uid_leases(&db, true),
            Err(StoreError::Sqlite(
                rusqlite::Error::FromSqlConversionFailure(1, _, _)
            ))
        ));
    }

    #[test]
    fn credential_history_checks_later_sqlite_errors_before_invalid_json() {
        use super::{load_credential_grants, StoreError};
        let db = rusqlite::Connection::open_in_memory().unwrap();
        db.execute_batch(
            r#"CREATE TABLE credential_grants(grant_id,job_id,attempt,harness,
                   files_json,state,refreshed_in_attempt,seq);
               INSERT INTO credential_grants VALUES
                   ('b','job',2,'claude','[]','intended',NULL,5),
                   ('a','job',1,'codex','["檔案","a\tb"]','revoked',0,5);"#,
        )
        .unwrap();
        let grants = load_credential_grants(&db, None).unwrap();
        assert_eq!(grants.len(), 2);
        assert_eq!(grants[0].id.0, "a");
        assert_eq!(grants[0].files, ["檔案", "a\tb"]);
        assert_eq!(grants[0].refreshed_in_attempt, Some(false));
        assert_eq!(grants[1].refreshed_in_attempt, None);
        let job = &grants[1].job;
        assert_eq!(load_credential_grants(&db, Some(job)).unwrap(), grants[1..]);
        db.execute(
            "UPDATE credential_grants SET files_json='?' WHERE grant_id='a'",
            [],
        )
        .unwrap();
        assert!(matches!(
            load_credential_grants(&db, None),
            Err(StoreError::Json(_))
        ));
        assert_eq!(load_credential_grants(&db, Some(job)).unwrap(), grants[1..]);
        db.execute(
            "UPDATE credential_grants SET files_json=X'00' WHERE grant_id='b'",
            [],
        )
        .unwrap();
        assert!(matches!(
            load_credential_grants(&db, None),
            Err(StoreError::Sqlite(rusqlite::Error::InvalidColumnType(
                4,
                _,
                _
            )))
        ));
    }

    #[test]
    fn open_dispatch_gates_validate_closed_rows_and_sqlite_errors_first() {
        use super::{load_dispatch_gates, load_open_dispatch_gates, StoreError};
        let db = rusqlite::Connection::open_in_memory().unwrap();
        db.execute_batch(
            r#"CREATE TABLE dispatch_gates(gate_id, reason, opened_seq, closed_seq, detail);
               INSERT INTO dispatch_gates VALUES
               ('c', 'release_switch', 2, NULL, '第三筆'),
               ('a', 'dr\u0061in', 1, 2, '已關閉'),
               ('b', 'intake_closed', 2, NULL, '第二筆');"#,
        )
        .unwrap();
        let all = load_dispatch_gates(&db).unwrap();
        assert_eq!(all.len(), 3);
        assert_eq!(
            all[0].reason,
            thala_domain::release::DispatchGateReason::Drain
        );
        assert_eq!(all[1].detail, "第二筆");
        assert_eq!(all[2].detail, "第三筆");
        assert_eq!(load_open_dispatch_gates(&db).unwrap(), all[1..]);

        for load in [load_dispatch_gates, load_open_dispatch_gates] {
            let tx = db.unchecked_transaction().unwrap();
            tx.execute_batch("UPDATE dispatch_gates SET closed_seq=-1 WHERE gate_id='a'")
                .unwrap();
            assert!(
                matches!(load(&tx), Err(StoreError::InvalidData(message)) if message=="dispatch gate close 序號為負值")
            );
            tx.execute_batch("UPDATE dispatch_gates SET reason='?' WHERE gate_id='a'")
                .unwrap();
            assert!(matches!(load(&tx), Err(StoreError::Json(_))));
            tx.execute_batch(
                "UPDATE dispatch_gates SET detail=CAST(X'FF' AS TEXT) WHERE gate_id='c'",
            )
            .unwrap();
            assert!(matches!(
                load(&tx),
                Err(StoreError::Sqlite(
                    rusqlite::Error::FromSqlConversionFailure(3, _, _)
                ))
            ));
        }
        assert_eq!(load_dispatch_gates(&db).unwrap(), all);
    }

    #[test]
    fn job_inputs_only_reuse_identical_text_in_the_same_read() {
        let c = rusqlite::Connection::open_in_memory().unwrap();
        let id = thala_domain::ids::ClaimId::from("c");
        let input = serde_json::json!({"skill_list_digest":"ab".repeat(32),
            "required_skill_digests":[],"seed_inputs":{},"candidate_input":null})
        .to_string();
        c.execute_batch("CREATE TABLE jobs AS SELECT '' AS job_id,1 AS attempt,'c' AS claim_id,'s' AS stage_id,'builder' AS persona,
            'local' AS agent_harness,'gate' AS agent_model,'bash' AS shell,lower(hex(zeroblob(32))) AS stage_contract_digest,
            '' AS input_manifest_json,'r' AS reservation_id,0 AS generation,'ready' AS state,1 AS is_current,0 AS terminal_collected,
            NULL AS runtime_instance_id,NULL AS pid,NULL AS process_start_time,NULL AS process_group_id,NULL AS nonce,1 AS created_seq;
            INSERT INTO jobs SELECT * FROM jobs;
            INSERT INTO jobs SELECT * FROM jobs;
            UPDATE jobs SET job_id='j'||rowid,created_seq=rowid;").unwrap();
        c.execute("UPDATE jobs SET input_manifest_json=?1", [&input])
            .unwrap();
        let read = || super::load_jobs(&c, &id);
        let base = read().unwrap();
        assert_eq!(base.len(), 4);
        let other = input.replace("abab", "cdcd");
        c.execute(
            "UPDATE jobs SET input_manifest_json=?1 WHERE job_id='j3'",
            [&other],
        )
        .unwrap();
        let jobs = read().unwrap();
        assert_eq!(jobs[..2], base[..2]);
        assert_ne!(jobs[2].input, base[2].input);
        assert_eq!(jobs[3], base[3]);
        c.execute("UPDATE jobs SET input_manifest_json=?1", [&other])
            .unwrap();
        assert_eq!(read().unwrap()[0].input, jobs[2].input);
        c.execute(
            "UPDATE jobs SET input_manifest_json=?1 WHERE job_id='j4'",
            [format!("{other}x")],
        )
        .unwrap();
        assert!(matches!(
            read(),
            Err(crate::connection::StoreError::Json(_))
        ));
    }

    use super::load_claim_facts;
    use crate::connection::open_in_memory;
    use thala_testkit::builders::{write_claim_facts_fixture, ClaimFactsBuilder};

    #[test]
    fn provider_tags_preserve_plain_strings_and_unknown_variant_errors() {
        use thala_domain::intervention::{InterventionKind, InterventionSourceKind};
        use thala_domain::judgment_provider::{
            JudgmentCallDeferralReason, JudgmentCallOutcomeKind, JudgmentProviderKind,
        };

        fn compare<T: serde::de::DeserializeOwned + std::fmt::Debug>(tag: &str) {
            let expected = serde_json::from_value::<T>(serde_json::Value::String(tag.to_owned()));
            assert_eq!(
                format!("{:?}", super::decode_tag::<T>(tag)),
                format!("{expected:?}")
            );
        }
        for tag in [
            "jev",
            "main_agent_declared",
            "classified_from_operator_action",
            "takeover",
            "break_glass",
            &"ab".repeat(32),
            "timeout",
            "rate_limited",
            "disabled",
            "provider_not_registered",
            "",
            r#""jev""#,
            r"\u006aev",
            "錯誤\n類別",
        ] {
            compare::<JudgmentProviderKind>(tag);
            compare::<JudgmentCallOutcomeKind>(tag);
            compare::<JudgmentCallDeferralReason>(tag);
            compare::<InterventionKind>(tag);
            compare::<InterventionSourceKind>(tag);
            compare::<thala_domain::digest::Digest>(tag);
        }
    }

    #[test]
    fn database_json_keeps_string_decoding_and_error_locations() {
        fn check<T: serde::de::DeserializeOwned + std::fmt::Debug + PartialEq>(source: &str) {
            let old = |value: &str| {
                serde_json::from_str::<T>(value)
                    .map_err(|error| super::StoreError::Json(error).to_string())
            };
            assert_eq!(
                super::decode::<T>(source).map_err(|e| e.to_string()),
                old(source)
            );
            assert_eq!(
                super::decode_quoted::<T>(source).map_err(|e| e.to_string()),
                old(&format!("\"{source}\""))
            );
        }

        for value in [
            r#"{"name":"測試😀","name":null}"#,
            r#""\ud83d\ude00""#,
            r#""\ud800""#,
            r#"{"x":7,"x":,"text":true}"#,
            r#"["重複","重複"]"#,
            "[]\nα",
            "0.3e400",
            "字\t元",
            &"x".repeat(64),
            &"x".repeat(65),
            &"[".repeat(129),
        ] {
            check::<serde_json::Value>(value);
            check::<Vec<String>>(value);
            check::<super::SnapshotBody>(value);
        }
    }

    #[test]
    fn reject_decisions_keep_both_readers_values_and_errors() {
        use super::{ClaimId, DecisionKind, StoreError};
        let db = rusqlite::Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE decisions(decision_id, claim_id, kind, content_json, created_seq);
             CREATE TABLE decision_clock(decision_id, op_id);
             INSERT INTO decision_clock VALUES ('d', 'op');
             INSERT INTO decisions VALUES ('d', 'claim', 'reject', NULL, 1);",
        )
        .unwrap();
        let claim = ClaimId::from("claim");
        let error = |err: StoreError| err.to_string();
        for source in [
            r#"{"reason":"第一筆","reason":"\t重審🙂\n","extra":"字串"}"#,
            r#"{"reason":"第二筆","other":{"text":"忽略"}}"#,
            r#"["一筆"]"#,
            r#"["一筆","兩筆"]"#,
            r#"{"reason":""}"#,
            r#"{"reason":false}"#,
            r#"{"extra":"無原因"}"#,
            r#"{"reason":"\ud800"}"#,
            "{}",
            "[]",
            "true",
            "null",
            "{",
        ] {
            db.execute("UPDATE decisions SET content_json=?1", [source])
                .unwrap();
            let tagged = || -> Result<serde_json::Value, StoreError> {
                let value: serde_json::Value = serde_json::from_str(source)?;
                Ok(serde_json::json!({"reject": value}))
            };
            let expected = tagged().and_then(|v| super::decode::<DecisionKind>(&v.to_string()));
            assert_eq!(
                super::load_decisions(&db, &claim)
                    .map(|mut rows| rows.remove(0).kind)
                    .map_err(error),
                expected.map_err(error),
                "{source}"
            );
            let expected = tagged().and_then(|v| Ok(serde_json::from_value::<DecisionKind>(v)?));
            assert_eq!(
                super::decision_kind_for_op_id(&db, "op")
                    .map(Option::unwrap)
                    .map_err(error),
                expected.map_err(error),
                "{source}"
            );
        }
    }

    #[test]
    fn reject_read_preserves_normalized_values_and_error_locations() {
        use super::{decode, decode_reject, Closure, DecisionKind};

        for source in [
            r#"{"reason":"  退回\n重審  ","decided_by":"d"}"#,
            r#"{"reason":"原","reason":"新","decided_by":""}"#,
            r#"{"reason":"\t","decided_by":"d"}"#,
            r#"{"reason":"原因"}"#,
            r#"{"decided_by":false,"reason":["x"]}"#,
            r#"{"reason":"保留","other":{"key":"值"},"decided_by":"d"}"#,
            r#"["拒絕","d"]"#,
            r#"{"reason":"未結束"#,
            "null",
        ] {
            let normalized = || {
                let payload: serde_json::Value = decode(source)?;
                Ok::<_, super::StoreError>(serde_json::json!({"reject": payload}).to_string())
            };
            let closure: Result<Closure, _> = normalized().and_then(|text| decode(&text));
            assert_eq!(
                decode_reject::<Closure>(source, serde_json::from_value).map_err(|e| e.to_string()),
                closure.map_err(|e| e.to_string()),
                "{source}"
            );
            let decision: Result<DecisionKind, _> = normalized().and_then(|text| decode(&text));
            assert_eq!(
                decode_reject::<DecisionKind>(source, serde_json::from_value)
                    .map_err(|e| e.to_string()),
                decision.map_err(|e| e.to_string()),
                "{source}"
            );
        }
    }

    #[test]
    fn evidence_gate_reads_still_check_later_rows_and_reviewers() {
        use super::{load_evidence_gate, EvidenceProducer, StoreError};
        let connection = open_in_memory().unwrap();
        let facts = ClaimFactsBuilder::t0();
        write_claim_facts_fixture(&connection, &facts).unwrap();
        let first = &facts.gates[0];
        let producer = EvidenceProducer::Gate {
            identity: first.identity(),
        };
        let reviewer = EvidenceProducer::Reviewer { round: 1 };
        assert_eq!(
            load_evidence_gate(&connection, &producer).unwrap().as_ref(),
            Some(first)
        );
        assert_eq!(load_evidence_gate(&connection, &reviewer).unwrap(), None);

        // 已匹配的 gate 和不需 gate 的 reviewer 都不得略過後續損壞資料。
        connection
            .execute_batch(
                "CREATE TEMP TABLE gates AS SELECT * FROM main.gates;
             INSERT INTO gates(gate_id,revision,how_to_execute,required_environment,
                 evidence_surfaces_json,ship_required,implementation_paths_json,
                 source_commit,content_digest,created_seq)
             SELECT gate_id || 'zzz', revision, how_to_execute, required_environment,
                 evidence_surfaces_json, ship_required, implementation_paths_json,
                 source_commit, content_digest, created_seq
             FROM main.gates ORDER BY gate_id DESC LIMIT 1;",
            )
            .unwrap();
        for source in [&producer, &reviewer] {
            assert!(matches!(
                load_evidence_gate(&connection, source),
                Err(StoreError::InvalidData(reason)) if reason.contains("content_digest 不一致")
            ));
        }
    }

    #[test]
    fn selected_evidence_and_candidates_still_check_later_rows() {
        use super::{
            load_candidates, load_evidence, load_evidence_by_id, load_matching_candidates,
            StoreError,
        };
        let connection = open_in_memory().unwrap();
        let facts = ClaimFactsBuilder::new("selected")
            .accepted_candidate("one", "base")
            .accepted_candidate("two", "base")
            .build();
        write_claim_facts_fixture(&connection, &facts).unwrap();
        let claim = &facts.claim.id;
        let evidence = load_evidence(&connection, claim).unwrap();
        let candidates = load_candidates(&connection, claim).unwrap();
        assert!(evidence.len() >= 2);
        assert_eq!(candidates.len(), 2);
        let first = || load_evidence_by_id(&connection, claim, &evidence[0].id);
        let selected =
            || load_matching_candidates(&connection, claim, &|id| *id == candidates[0].id);
        assert_eq!(first().unwrap().as_ref(), Some(&evidence[0]));
        assert_eq!(selected().unwrap(), candidates[..1]);
        connection.execute_batch(
            "CREATE TEMP TABLE evidence AS SELECT * FROM main.evidence;
             CREATE TEMP TABLE candidates AS SELECT * FROM main.candidates;
             UPDATE evidence SET verdict = 'bad' WHERE evidence_id = (SELECT evidence_id FROM evidence ORDER BY created_seq DESC, evidence_id DESC LIMIT 1);
             UPDATE candidates SET kind = 'bad' WHERE candidate_id = (SELECT candidate_id FROM candidates ORDER BY created_seq DESC, candidate_id DESC LIMIT 1);"
        ).unwrap();
        assert!(
            matches!(first(), Err(StoreError::InvalidData(m)) if m == "未知 evidence verdict：bad")
        );
        assert!(
            matches!(selected(), Err(StoreError::InvalidData(m)) if m == "未知 candidate kind：bad")
        );
    }

    #[test]
    fn dispatch_reads_validate_every_reservation_and_keep_open_slots_on_recheck() {
        use super::{
            load_claim_facts_for_dispatch, load_subscription_reservations, ReservationRows,
            StoreError,
        };

        let connection = open_in_memory().unwrap();
        let facts = ClaimFactsBuilder::t0();
        write_claim_facts_fixture(&connection, &facts).unwrap();
        let id = &facts.claim.id;
        connection
            .execute_batch(
                "CREATE TEMP TABLE subscription_reservations(
                job_id, attempt, subscription, quota_pct, reserved_seq, released_seq);
             INSERT INTO subscription_reservations VALUES
                ('closed',1,'codex',15,1,2),('other',1,'claude',30,2,NULL),
                ('second',2,'codex',12,3,NULL),('first',1,'codex',20,3,NULL);",
            )
            .unwrap();
        let mut full = load_claim_facts(&connection, id).unwrap();
        let all = std::mem::take(&mut full.resources.subscription_reservations);
        assert_eq!(all.len(), 4);
        assert_eq!(all[0].released_seq, Some(super::Seq(2)));
        assert_eq!(
            load_claim_facts_for_dispatch(&connection, id, &mut |_| {}).unwrap(),
            full
        );
        let open = || load_subscription_reservations(&connection, ReservationRows::Open("codex"));
        assert_eq!(open().unwrap(), all[2..]);
        assert_eq!(all[2].job.job.as_ref(), "first");

        // 初讀和重讀都須核對其他訂閱與已釋放的列。後面的 SQLite 欄位錯誤優先於負序號。
        connection
            .execute_batch(
                "INSERT INTO subscription_reservations VALUES
               ('bad',1,'codex',10,-1,NULL),('late',1,'other',256,5,6);",
            )
            .unwrap();
        for result in [
            load_claim_facts(&connection, id),
            load_claim_facts_for_dispatch(&connection, id, &mut |_| {}),
        ] {
            assert!(matches!(
                result,
                Err(StoreError::Sqlite(
                    rusqlite::Error::IntegralValueOutOfRange(3, 256)
                ))
            ));
        }
        assert!(matches!(
            open(),
            Err(StoreError::Sqlite(
                rusqlite::Error::IntegralValueOutOfRange(3, 256)
            ))
        ));
        connection
            .execute(
                "DELETE FROM subscription_reservations WHERE job_id = 'late'",
                [],
            )
            .unwrap();
        let first = load_claim_facts_for_dispatch(&connection, id, &mut |_| {}).unwrap_err();
        assert!(matches!(first, StoreError::InvalidData(message) if message.contains("-1")));
        assert_eq!(open().unwrap()[0].reserved_seq, super::Seq(0));
    }

    #[test]
    fn quoted_columns_preserve_escapes_and_errors_across_buffer_boundary() {
        let decode = |input: &str| {
            super::decode::<serde_json::Value>(&format!("\"{input}\"")).map_err(|e| e.to_string())
        };
        for n in [0, 1, 58, 63, 64, 65, 256] {
            for suffix in ["", "文", r"\u6211", r#"\""#, "\n", "\\"] {
                let input = format!("{}{suffix}", "a".repeat(n));
                assert_eq!(
                    super::decode_quoted(&input).map_err(|e| e.to_string()),
                    decode(&input)
                );
            }
        }
    }

    #[test]
    fn digest_column_preserves_json_escapes_and_error_positions() {
        let plain = "af".repeat(32);
        let escaped = format!(r"\u0061{}", &plain[1..]);
        assert_eq!(
            super::digest(&escaped).unwrap(),
            super::digest(&plain).unwrap()
        );
        for invalid in ["A".repeat(64), "f".repeat(63), "\\".repeat(64), "界".into()] {
            let old = super::decode::<super::Digest>(&format!("\"{invalid}\"")).unwrap_err();
            assert_eq!(
                super::digest(&invalid).unwrap_err().to_string(),
                old.to_string()
            );
        }
    }

    #[test]
    fn release_history_checks_later_sqlite_columns_before_reporting_json_errors() {
        use super::{
            load_release_manifests, load_release_promotions, load_release_requests, StoreError,
        };
        let db = rusqlite::Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE release_records(release_id, manifest_json, binary_sha256, installed_seq);
             INSERT INTO release_records VALUES ('a', '{', 'bad', 1), ('b', '{}', x'ff', 2);
             CREATE TABLE release_requests(request_seq, payload_json, processed_unix);
             INSERT INTO release_requests VALUES (1, '{', NULL), (2, x'ff', 1);
             CREATE TABLE release_promotions(promotion_id, from_release, to_release,
                approved_sha256, origin, state, backup_path, backup_sha256, reason, requested_seq, updated_seq);
             INSERT INTO release_promotions VALUES
                ('a',NULL,'r','bad','cli','requested',NULL,NULL,NULL,1,1),
                ('b',NULL,'r','bad','cli','requested',NULL,x'ff',NULL,2,2);",
        ).unwrap();
        for (error, column) in [
            (load_release_manifests(&db).unwrap_err(), 1),
            (load_release_requests(&db, false).unwrap_err(), 1),
            (load_release_promotions(&db).unwrap_err(), 7),
        ] {
            assert!(matches!(error, StoreError::Sqlite(
                rusqlite::Error::InvalidColumnType(index, _, rusqlite::types::Type::Blob)
            ) if index == column));
        }
        assert!(matches!(
            load_release_requests(&db, true),
            Err(StoreError::Json(_))
        ));
        db.execute_batch(
            "DELETE FROM release_records WHERE installed_seq = 2;
             DELETE FROM release_promotions WHERE requested_seq = 2;",
        )
        .unwrap();
        assert!(matches!(
            load_release_manifests(&db),
            Err(StoreError::Json(_))
        ));
        assert!(matches!(
            load_release_promotions(&db),
            Err(StoreError::Json(_))
        ));
    }

    #[test]
    fn load_claim_facts_rejects_latest_spec_content_version_mismatch() {
        let facts = ClaimFactsBuilder::t0();
        let connection = open_in_memory().unwrap();
        write_claim_facts_fixture(&connection, &facts).unwrap();

        let content_json = serde_json::to_string(&facts.spec).unwrap();
        let latest_version = facts.spec.version + 1;
        connection
            .execute(
                "INSERT INTO specs(spec_id, version, content_json, content_digest, derived_from_candidate_id, created_seq) VALUES (?1, ?2, ?3, ?4, NULL, ?5)",
                rusqlite::params![
                    facts.spec.id.as_ref(),
                    latest_version,
                    content_json,
                    facts.spec.content_digest().to_string(),
                    999_i64
                ],
            )
            .unwrap();

        let error = load_claim_facts(&connection, &facts.claim.id).unwrap_err();
        assert!(
            matches!(&error, crate::connection::StoreError::InvalidData(message)
                if message.contains("spec row 身分與版本不一致")),
            "expected the load_spec identity error, got {error:?}"
        );
    }
}
