//! 舊環境退役的純計畫與判定。
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RetireStageKind {
    BeforeIrreversible,
    Irreversible,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RetireStepKind {
    CloseWrites,
    ConfirmZeros,
    Preserve,
    Readback,
    DisableRestart,
    StopContainer,
    ConfirmStopped,
    SwitchConsumers,
    RemoveContainer,
    RemoveVolumes,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RetireStepRecord {
    pub stage: RetireStageKind,
    pub kind: RetireStepKind,
    pub container: String,
    pub volumes: Vec<String>,
}
const BEFORE: [RetireStepKind; 8] = [
    RetireStepKind::CloseWrites,
    RetireStepKind::ConfirmZeros,
    RetireStepKind::Preserve,
    RetireStepKind::Readback,
    RetireStepKind::DisableRestart,
    RetireStepKind::StopContainer,
    RetireStepKind::ConfirmStopped,
    RetireStepKind::SwitchConsumers,
];
pub fn retire_plan(container: &str, volumes: &[String]) -> Result<Vec<RetireStepRecord>, String> {
    if container.trim().is_empty() {
        return Err("容器名稱不可為空".into());
    }
    let mut seen = BTreeSet::new();
    if volumes
        .iter()
        .any(|v| v.trim().is_empty() || !seen.insert(v))
    {
        return Err("volume 名稱不可為空或重複".into());
    }
    Ok(BEFORE
        .into_iter()
        .chain([
            RetireStepKind::RemoveContainer,
            RetireStepKind::RemoveVolumes,
        ])
        .map(|kind| RetireStepRecord {
            stage: if BEFORE.contains(&kind) {
                RetireStageKind::BeforeIrreversible
            } else {
                RetireStageKind::Irreversible
            },
            kind,
            container: container.into(),
            volumes: volumes.to_vec(),
        })
        .collect())
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RetireFactsRecord {
    pub intake_closed: Option<bool>,
    pub open_claims: Option<u64>,
    pub active_attempts: Option<u64>,
    pub unreconciled_git_operations: Option<u64>,
    pub merge_queue_entries: Option<u64>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum RetireBlockReason {
    IntakeOpen,
    OpenClaims(u64),
    ActiveAttempts(u64),
    UnreconciledGitOperations(u64),
    MergeQueue(u64),
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RetireEvaluation {
    pub blockers: Vec<RetireBlockReason>,
}
pub fn judge_retire_ready(facts: &RetireFactsRecord) -> Result<RetireEvaluation, String> {
    let (Some(closed), Some(claims), Some(attempts), Some(git), Some(queue)) = (
        facts.intake_closed,
        facts.open_claims,
        facts.active_attempts,
        facts.unreconciled_git_operations,
        facts.merge_queue_entries,
    ) else {
        return Err("退役事實不完整".into());
    };
    let mut blockers = Vec::new();
    if !closed {
        blockers.push(RetireBlockReason::IntakeOpen);
    }
    if claims > 0 {
        blockers.push(RetireBlockReason::OpenClaims(claims));
    }
    if attempts > 0 {
        blockers.push(RetireBlockReason::ActiveAttempts(attempts));
    }
    if git > 0 {
        blockers.push(RetireBlockReason::UnreconciledGitOperations(git));
    }
    if queue > 0 {
        blockers.push(RetireBlockReason::MergeQueue(queue));
    }
    Ok(RetireEvaluation { blockers })
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreservedFileRecord {
    pub path: String,
    pub sha256: String,
    pub bytes: u64,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreservedRefRecord {
    pub ref_name: String,
    pub oid: String,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreservationManifestRecord {
    pub db_backup: PreservedFileRecord,
    pub git_bundle: PreservedFileRecord,
    pub container_config: PreservedFileRecord,
    pub bundle_refs: Vec<PreservedRefRecord>,
    pub evidence_files: Vec<PreservedFileRecord>,
    pub retain_until_unix: i64,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreservationVerdict {
    pub passed: bool,
    pub issues: Vec<String>,
}
pub fn judge_preservation(
    manifest: &PreservationManifestRecord,
    expected_refs: &[PreservedRefRecord],
    expected_evidence: &[String],
    min_retain_until_unix: i64,
) -> PreservationVerdict {
    let mut issues = Vec::new();
    for r in expected_refs {
        if !manifest.bundle_refs.contains(r) {
            issues.push(format!("ref 缺少或 oid 不符：{}", r.ref_name));
        }
    }
    for path in expected_evidence {
        if !manifest.evidence_files.iter().any(|f| &f.path == path) {
            issues.push(format!("缺少 evidence：{path}"));
        }
    }
    let mut paths = BTreeSet::new();
    for f in [
        &manifest.db_backup,
        &manifest.git_bundle,
        &manifest.container_config,
    ]
    .into_iter()
    .chain(&manifest.evidence_files)
    {
        if f.path.trim().is_empty() {
            issues.push("保存路徑為空".into());
        }
        if !paths.insert(&f.path) {
            issues.push(format!("保存路徑重複：{}", f.path));
        }
        if f.sha256.len() != 64
            || !f
                .sha256
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            issues.push(format!("sha256 格式錯誤：{}", f.path));
        }
    }
    if manifest.retain_until_unix < min_retain_until_unix {
        issues.push("保存期限不足".into());
    }
    PreservationVerdict {
        passed: issues.is_empty(),
        issues,
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadbackCandidateRecord {
    pub claim_id: String,
    pub ship_ref: Option<String>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadbackResultRecord {
    pub claim_id: String,
    pub candidate_ok: bool,
    pub evidence_ok: bool,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadbackVerdict {
    pub passed: bool,
    pub failed_claims: Vec<String>,
}
pub fn select_readback_samples(
    closed: &[ReadbackCandidateRecord],
    seed: &str,
    count: usize,
) -> Vec<ReadbackCandidateRecord> {
    let mut sorted = closed.to_vec();
    sorted.sort_by(|a, b| {
        let hash = |c: &ReadbackCandidateRecord| {
            let mut h = Sha256::new();
            h.update(seed.as_bytes());
            h.update(c.claim_id.as_bytes());
            h.finalize()
        };
        hash(a)
            .cmp(&hash(b))
            .then_with(|| a.claim_id.cmp(&b.claim_id))
            .then_with(|| a.ship_ref.cmp(&b.ship_ref))
    });
    let count = if sorted.iter().any(|c| c.ship_ref.is_some()) {
        count.max(1)
    } else {
        count
    };
    let mut samples = sorted.iter().take(count).cloned().collect::<Vec<_>>();
    if !samples.is_empty() && !samples.iter().any(|c| c.ship_ref.is_some()) {
        if let Some(ship) = sorted.iter().find(|c| c.ship_ref.is_some()) {
            let last = samples.len() - 1;
            samples[last] = ship.clone();
        }
    }
    samples
}
pub fn judge_readback(
    samples: &[ReadbackCandidateRecord],
    results: &[ReadbackResultRecord],
) -> ReadbackVerdict {
    let failed_claims = samples
        .iter()
        .filter(|s| {
            let matches: Vec<_> = results
                .iter()
                .filter(|r| r.claim_id == s.claim_id)
                .collect();
            matches.len() != 1 || !matches[0].candidate_ok || !matches[0].evidence_ok
        })
        .map(|s| s.claim_id.clone())
        .collect::<Vec<_>>();
    ReadbackVerdict {
        passed: failed_claims.is_empty(),
        failed_claims,
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RetireProgressRecord {
    pub completed: Vec<RetireStepKind>,
}
pub fn judge_irreversible_ready(
    progress: &RetireProgressRecord,
    step10_started: bool,
) -> Result<(), String> {
    if !step10_started || !BEFORE.iter().all(|s| progress.completed.contains(s)) {
        return Err("尚未完成退役前置步驟或進入第 10 步".into());
    }
    Ok(())
}
pub fn judge_volume_removal(
    fixed_volumes: &[String],
    existing: &[String],
    container_running: bool,
    restart_policy: &str,
    readback: &ReadbackVerdict,
    preservation: &PreservationVerdict,
) -> Result<Vec<String>, String> {
    if container_running
        || restart_policy != "no"
        || !readback.passed
        || !readback.failed_claims.is_empty()
        || !preservation.passed
        || !preservation.issues.is_empty()
    {
        return Err("移除 volume 的前置條件未通過".into());
    }
    let mut seen = BTreeSet::new();
    Ok(fixed_volumes
        .iter()
        .filter(|v| existing.contains(v) && seen.insert(*v))
        .cloned()
        .collect())
}
