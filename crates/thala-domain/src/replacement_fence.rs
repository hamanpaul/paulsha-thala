use crate::ids::ClaimId;
use crate::release::VolumeSetKey;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FenceState {
    #[default]
    NotEstablished,
    Established,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReplacementFence {
    pub state: FenceState,
    pub legacy_stopped: bool,
    pub clean_scan_after_stop: bool,
    pub legacy_claims: BTreeMap<String, bool>,
    pub pending_attempts: u32,
    pub unreconciled_git_ops: u32,
    pub live_writers: BTreeSet<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FenceEvent {
    AuthorityScan,
    LegacyCreateClaim { id: String, by: String },
    Establish,
    StopLegacy,
    WriterWrite { writer: String },
    WriterRestart { writer: String },
    WriterStopped { writer: String },
    AttemptSettled,
    GitOpReconciled,
    RequestDestructiveDelete,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FenceOutcome {
    Scanned {
        clean: bool,
    },
    Stop {
        non_terminal: Vec<String>,
        attempts: u32,
        git_ops: u32,
        writers: Vec<String>,
    },
    CreateAccepted,
    CreateRejected,
    WriteRejected,
    Stopped,
    DeleteAllowed,
    DeleteRefused(DeleteRefusal),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeleteRefusal {
    FenceNotEstablished,
    LegacyNotStopped,
    NoScanAfterStop,
    NonTerminalClaims,
    AttemptsPending,
    GitOpsUnreconciled,
    WritersAlive,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct InstallerRunId(pub String);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InstallerStepKind {
    AcquireLock,
    EstablishFence,
    VerifyFenceEffective,
    StopLegacy,
    AwaitShutdownAck,
    AuthorityScan,
    VerifyZero,
    StopIfAnyFailed,
    VerifyNoAutoRestart,
    RemoveLegacy,
    VerifyAbsent,
    InstallThala,
    InitializeSqlite,
    Doctor,
    ProductionSmoke,
    EnableThala,
    ReleaseLock,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LegacyScanRecord {
    pub non_terminal_claims: Vec<String>,
    pub active_attempts: u32,
    pub pending_effects: u32,
    pub live_writers: Vec<String>,
    pub scanned_unix: u64,
    /// 因已套用的 owner 裁決且 phase 為 merged 而不計入 pending_effects 的 run（`run_id phase=merged`）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub settled_by_ruling: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InstallerStopReason {
    LockHeld,
    LockHolderDead { run: InstallerRunId },
    FenceIneffective { surface: String },
    ShutdownNotAcknowledged,
    NonTerminalClaims,
    ActiveAttempts,
    PendingEffects,
    LiveWriters,
    WriterCanRestart { writer: String },
    AbsenceNotVerified,
    InstallFailed,
    DoctorFailed,
    SmokeFailed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InstallProgressRecord {
    pub installer_run_label: String,
    pub container_started: bool,
    pub volume_set_key: Option<VolumeSetKey>,
    pub repo_seeded: bool,
    pub healthy: bool,
    pub smoke_claim: Option<ClaimId>,
    pub smoke_submitted: bool,
    pub smoke_done: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deployment_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub db_identity: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub smoke_submit_sha256: Option<String>,
    /// 第 14 步安裝後驗證的進度；沒有時不序列化，舊 journal 照常可讀。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub post_install: Option<PostInstallProgressRecord>,
    /// 交接 marker 檔原始位元組的 sha256；已寫入並記錄後才有值，沒有時不序列化。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handoff_marker_sha256: Option<String>,
}

/// 安裝後驗證的進度：重啟意圖先落盤，重啟完成與驗證結果隨後記錄。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PostInstallProgressRecord {
    /// 重啟前的 runtime instance id（重啟意圖）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance_before_restart: Option<String>,
    /// 重啟完成後的 runtime instance id。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance_after_restart: Option<String>,
    /// 預期值（單行 JSON）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected: Option<String>,
    /// 最後一次實測值（單行 JSON）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verified_unix: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InstallerRunRecord {
    pub id: InstallerRunId,
    pub step: InstallerStepKind,
    pub fence: ReplacementFence,
    pub first_scan: Option<LegacyScanRecord>,
    pub post_shutdown_scan: Option<LegacyScanRecord>,
    pub stopped: Option<InstallerStopReason>,
    pub deletion_started: bool,
    pub recovered_from: Option<InstallerRunId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub install_progress: Option<InstallProgressRecord>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub aborted: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<InstallerTargetRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replacement: Option<InstallerReplacementRecord>,
    pub journal_seq: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InstallerBindingRecord {
    pub adapter_kind: String,
    pub fixed_list_sha256: String,
    pub source_tree: String,
    pub host_id: String,
    pub owner_uid: u32,
    pub home: String,
    pub state_dir: String,
    pub deployment_sha256: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InstallerItemScopeKind {
    Disable,
    Removal,
    Git,
    Retire,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InstallerItemKey {
    pub scope: InstallerItemScopeKind,
    pub id: String,
    pub step: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InstallerItemRecord {
    pub key: InstallerItemKey,
    pub original: Option<serde_json::Value>,
    pub observation: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum OwnerSignoffRecord {
    FixedList {
        fixed_list_sha256: String,
        recorded_unix: i64,
    },
    StartTime {
        start_unix: i64,
        recorded_unix: i64,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InstallerReplacementRecord {
    pub binding: InstallerBindingRecord,
    pub items: Vec<InstallerItemRecord>,
    pub signoffs: Vec<OwnerSignoffRecord>,
    pub resume_removal: bool,
}

impl InstallerReplacementRecord {
    pub fn record_item_intent(
        &mut self,
        key: InstallerItemKey,
        original: Option<serde_json::Value>,
    ) -> Result<(), String> {
        if !self.item_intended(&key) {
            self.items.push(InstallerItemRecord {
                key,
                original,
                observation: None,
            });
        }
        Ok(())
    }
    pub fn record_item_result(
        &mut self,
        key: &InstallerItemKey,
        observation: String,
    ) -> Result<(), String> {
        let item = self
            .items
            .iter_mut()
            .find(|item| &item.key == key)
            .ok_or_else(|| "缺少項目意圖".to_string())?;
        match &item.observation {
            Some(existing) if existing != &observation => Err("項目結果不可改寫".into()),
            Some(_) => Ok(()),
            None => {
                item.observation = Some(observation);
                Ok(())
            }
        }
    }
    pub fn item_intended(&self, key: &InstallerItemKey) -> bool {
        self.items.iter().any(|item| &item.key == key)
    }
    pub fn item_completed(&self, key: &InstallerItemKey) -> bool {
        self.items
            .iter()
            .any(|item| &item.key == key && item.observation.is_some())
    }
    pub fn item_original(&self, key: &InstallerItemKey) -> Option<&serde_json::Value> {
        self.items
            .iter()
            .find(|item| &item.key == key)
            .and_then(|item| item.original.as_ref())
    }
    pub fn validate(&self) -> Result<(), String> {
        let mut keys = BTreeSet::new();
        if self.items.iter().any(|item| !keys.insert(&item.key)) {
            return Err("項目 key 重複".into());
        }
        for value in [
            &self.binding.fixed_list_sha256,
            &self.binding.deployment_sha256,
        ] {
            if value.len() != 64
                || !value
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            {
                return Err("digest 格式錯誤".into());
            }
        }
        if [
            &self.binding.adapter_kind,
            &self.binding.source_tree,
            &self.binding.host_id,
            &self.binding.home,
            &self.binding.state_dir,
        ]
        .iter()
        .any(|value| value.is_empty())
        {
            return Err("binding 欄位不可為空".into());
        }
        Ok(())
    }
    pub fn judge_signoffs(&self, now_unix: i64) -> Result<(), String> {
        let mut fixed = 0;
        let mut starts = 0;
        let mut errors = Vec::new();
        for signoff in &self.signoffs {
            match signoff {
                OwnerSignoffRecord::FixedList {
                    fixed_list_sha256, ..
                } => {
                    fixed += 1;
                    if fixed_list_sha256 != &self.binding.fixed_list_sha256 {
                        errors.push("固定清單 digest 不符");
                    }
                }
                OwnerSignoffRecord::StartTime { start_unix, .. } => {
                    starts += 1;
                    if now_unix < *start_unix {
                        errors.push("尚未到交接開始時間");
                    }
                }
            }
        }
        if fixed != 1 {
            errors.push("固定清單簽核須恰好一筆");
        }
        if starts != 1 {
            errors.push("開始時間簽核須恰好一筆");
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join("；"))
        }
    }
}

/// Legacy root bound to a run before any legacy side effect (§4.9).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InstallerTargetRecord {
    pub root: String,
    pub device: u64,
    pub inode: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InstallerLockRecord {
    pub run: InstallerRunId,
    pub pid: u32,
    pub start_time_ticks: u64,
    pub nonce: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InstallerStepEvent {
    LockAcquired,
    LockBusy,
    FenceEstablished,
    FenceProbe { surface: String, rejected: bool },
    LegacyStopped,
    ShutdownAcked { acknowledged: bool },
    Scanned(LegacyScanRecord),
    AutoRestartProbe { writer: String, can_restart: bool },
    RemovalProgress { finished: bool },
    AbsenceVerified { absent: bool },
    StepSucceeded,
    StepFailed { detail: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InstallerStepOutcome {
    Advance(InstallerStepKind),
    Stop(InstallerStopReason),
    Done,
}

pub fn installer_next(
    run: &InstallerRunRecord,
    event: &InstallerStepEvent,
) -> (InstallerRunRecord, InstallerStepOutcome) {
    let mut next = run.clone();
    if let Some(reason) = &run.stopped {
        return (next, InstallerStepOutcome::Stop(reason.clone()));
    }
    let resume = run.deletion_started
        && run
            .replacement
            .as_ref()
            .is_some_and(|replacement| replacement.resume_removal);
    if resume && matches!(event, InstallerStepEvent::Scanned(_)) {
        return (next, InstallerStepOutcome::Advance(run.step));
    }
    if resume && run.step < InstallerStepKind::RemoveLegacy {
        let allowed = matches!(event, InstallerStepEvent::StepFailed { .. })
            || matches!(
                (run.step, event),
                (
                    InstallerStepKind::VerifyFenceEffective,
                    InstallerStepEvent::StepSucceeded | InstallerStepEvent::FenceProbe { .. }
                ) | (
                    InstallerStepKind::AwaitShutdownAck,
                    InstallerStepEvent::ShutdownAcked { .. }
                ) | (
                    InstallerStepKind::VerifyNoAutoRestart,
                    InstallerStepEvent::StepSucceeded | InstallerStepEvent::AutoRestartProbe { .. }
                )
            );
        if !allowed {
            return (next, InstallerStepOutcome::Advance(run.step));
        }
    }
    let mut advance = |step| {
        next.step = step;
        next.journal_seq = next.journal_seq.saturating_add(1);
        InstallerStepOutcome::Advance(step)
    };
    let outcome = match (run.step, event) {
        (_, InstallerStepEvent::Scanned(scan))
            if run.fence.state == FenceState::NotEstablished
                && !run.fence.legacy_stopped
                && run.first_scan.is_none() =>
        {
            next.first_scan = Some(scan.clone());
            advance(run.step)
        }
        (InstallerStepKind::AcquireLock, InstallerStepEvent::LockBusy) => {
            stop_installer(&mut next, InstallerStopReason::LockHeld)
        }
        (InstallerStepKind::AcquireLock, InstallerStepEvent::LockAcquired) => {
            advance(InstallerStepKind::EstablishFence)
        }
        (InstallerStepKind::EstablishFence, InstallerStepEvent::FenceEstablished) => {
            let (fence, _) = fence_apply(&run.fence, &FenceEvent::Establish);
            next.fence = fence;
            advance(InstallerStepKind::VerifyFenceEffective)
        }
        (InstallerStepKind::VerifyFenceEffective, InstallerStepEvent::StepSucceeded) => {
            advance(if resume {
                InstallerStepKind::AwaitShutdownAck
            } else {
                InstallerStepKind::StopLegacy
            })
        }
        (
            InstallerStepKind::VerifyFenceEffective,
            InstallerStepEvent::FenceProbe { surface, rejected },
        ) => {
            if !rejected {
                stop_installer(
                    &mut next,
                    InstallerStopReason::FenceIneffective {
                        surface: surface.clone(),
                    },
                )
            } else {
                InstallerStepOutcome::Advance(run.step)
            }
        }
        (InstallerStepKind::StopLegacy, InstallerStepEvent::LegacyStopped) => {
            let (fence, _) = fence_apply(&run.fence, &FenceEvent::StopLegacy);
            next.fence = fence;
            advance(InstallerStepKind::AwaitShutdownAck)
        }
        (
            InstallerStepKind::AwaitShutdownAck,
            InstallerStepEvent::ShutdownAcked { acknowledged: true },
        ) => advance(if resume {
            InstallerStepKind::VerifyNoAutoRestart
        } else {
            InstallerStepKind::AuthorityScan
        }),
        (
            InstallerStepKind::AwaitShutdownAck,
            InstallerStepEvent::ShutdownAcked {
                acknowledged: false,
            },
        ) => stop_installer(&mut next, InstallerStopReason::ShutdownNotAcknowledged),
        (InstallerStepKind::AuthorityScan, InstallerStepEvent::Scanned(scan)) => {
            next.post_shutdown_scan = Some(scan.clone());
            next.fence.pending_attempts = scan.active_attempts;
            next.fence.unreconciled_git_ops = scan.pending_effects;
            next.fence.live_writers = scan.live_writers.iter().cloned().collect();
            next.fence.legacy_claims.retain(|_, terminal| *terminal);
            for claim in &scan.non_terminal_claims {
                next.fence.legacy_claims.insert(claim.clone(), false);
            }
            let (fence, _) = fence_apply(&next.fence, &FenceEvent::AuthorityScan);
            next.fence = fence;
            advance(InstallerStepKind::VerifyZero)
        }
        (InstallerStepKind::VerifyZero, InstallerStepEvent::StepSucceeded) => {
            advance(InstallerStepKind::StopIfAnyFailed)
        }
        (InstallerStepKind::StopIfAnyFailed, InstallerStepEvent::StepSucceeded) => {
            if let Some(reason) = next.post_shutdown_scan.as_ref().and_then(scan_stop_reason) {
                stop_installer(&mut next, reason)
            } else {
                advance(InstallerStepKind::VerifyNoAutoRestart)
            }
        }
        (
            InstallerStepKind::VerifyNoAutoRestart,
            InstallerStepEvent::AutoRestartProbe {
                writer,
                can_restart: true,
            },
        ) => stop_installer(
            &mut next,
            InstallerStopReason::WriterCanRestart {
                writer: writer.clone(),
            },
        ),
        (
            InstallerStepKind::VerifyNoAutoRestart,
            InstallerStepEvent::AutoRestartProbe {
                can_restart: false, ..
            },
        ) => InstallerStepOutcome::Advance(run.step),
        (InstallerStepKind::VerifyNoAutoRestart, InstallerStepEvent::StepSucceeded) if resume => {
            advance(InstallerStepKind::RemoveLegacy)
        }
        (InstallerStepKind::VerifyNoAutoRestart, InstallerStepEvent::StepSucceeded) => {
            let (fence, result) = fence_apply(&run.fence, &FenceEvent::RequestDestructiveDelete);
            next.fence = fence;
            if result == FenceOutcome::DeleteAllowed {
                next.deletion_started = true;
                advance(InstallerStepKind::RemoveLegacy)
            } else {
                stop_installer(&mut next, InstallerStopReason::AbsenceNotVerified)
            }
        }
        (InstallerStepKind::RemoveLegacy, InstallerStepEvent::RemovalProgress { finished }) => {
            next.deletion_started = true;
            if *finished {
                advance(InstallerStepKind::VerifyAbsent)
            } else {
                InstallerStepOutcome::Advance(run.step)
            }
        }
        (InstallerStepKind::VerifyAbsent, InstallerStepEvent::AbsenceVerified { absent: true }) => {
            advance(InstallerStepKind::InstallThala)
        }
        (
            InstallerStepKind::VerifyAbsent,
            InstallerStepEvent::AbsenceVerified { absent: false },
        ) => stop_installer(&mut next, InstallerStopReason::AbsenceNotVerified),
        (InstallerStepKind::InstallThala, InstallerStepEvent::StepSucceeded) => {
            if next
                .install_progress
                .as_ref()
                .is_some_and(install_progress_complete)
            {
                advance(InstallerStepKind::InitializeSqlite)
            } else {
                stop_installer(&mut next, InstallerStopReason::InstallFailed)
            }
        }
        (InstallerStepKind::InitializeSqlite, InstallerStepEvent::StepSucceeded) => {
            advance(InstallerStepKind::Doctor)
        }
        (InstallerStepKind::Doctor, InstallerStepEvent::StepSucceeded) => {
            advance(InstallerStepKind::ProductionSmoke)
        }
        (InstallerStepKind::ProductionSmoke, InstallerStepEvent::StepSucceeded) => {
            if next
                .install_progress
                .as_ref()
                .is_some_and(|p| p.smoke_submitted && p.smoke_done)
            {
                advance(InstallerStepKind::EnableThala)
            } else {
                stop_installer(&mut next, InstallerStopReason::SmokeFailed)
            }
        }
        (InstallerStepKind::EnableThala, InstallerStepEvent::StepSucceeded) => {
            advance(InstallerStepKind::ReleaseLock)
        }
        (InstallerStepKind::ReleaseLock, InstallerStepEvent::StepSucceeded) => {
            next.step = InstallerStepKind::ReleaseLock;
            next.journal_seq = next.journal_seq.saturating_add(1);
            InstallerStepOutcome::Done
        }
        (step, InstallerStepEvent::StepFailed { detail: _ }) => {
            let reason = match step {
                InstallerStepKind::Doctor => InstallerStopReason::DoctorFailed,
                InstallerStepKind::InstallThala | InstallerStepKind::InitializeSqlite => {
                    InstallerStopReason::InstallFailed
                }
                InstallerStepKind::ProductionSmoke => InstallerStopReason::SmokeFailed,
                InstallerStepKind::VerifyFenceEffective => InstallerStopReason::FenceIneffective {
                    surface: "unknown".into(),
                },
                InstallerStepKind::AwaitShutdownAck => InstallerStopReason::ShutdownNotAcknowledged,
                InstallerStepKind::VerifyAbsent => InstallerStopReason::AbsenceNotVerified,
                _ => InstallerStopReason::AbsenceNotVerified,
            };
            stop_installer(&mut next, reason)
        }
        _ => InstallerStepOutcome::Advance(run.step),
    };
    (next, outcome)
}

fn stop_installer(
    run: &mut InstallerRunRecord,
    reason: InstallerStopReason,
) -> InstallerStepOutcome {
    run.stopped = Some(reason.clone());
    run.journal_seq = run.journal_seq.saturating_add(1);
    InstallerStepOutcome::Stop(reason)
}

fn scan_stop_reason(scan: &LegacyScanRecord) -> Option<InstallerStopReason> {
    if !scan.non_terminal_claims.is_empty() {
        Some(InstallerStopReason::NonTerminalClaims)
    } else if scan.active_attempts > 0 {
        Some(InstallerStopReason::ActiveAttempts)
    } else if scan.pending_effects > 0 {
        Some(InstallerStopReason::PendingEffects)
    } else if !scan.live_writers.is_empty() {
        Some(InstallerStopReason::LiveWriters)
    } else {
        None
    }
}

fn install_progress_complete(progress: &InstallProgressRecord) -> bool {
    progress.container_started
        && progress.volume_set_key.is_some()
        && progress.repo_seeded
        && progress.healthy
}

pub fn fence_apply(
    fence: &ReplacementFence,
    event: &FenceEvent,
) -> (ReplacementFence, FenceOutcome) {
    let mut next = fence.clone();
    let outcome = match event {
        FenceEvent::AuthorityScan => {
            let clean = is_clean(&next);
            next.clean_scan_after_stop = next.legacy_stopped && clean;
            let unresolved_authority = next.legacy_claims.values().any(|terminal| !terminal)
                || next.pending_attempts > 0
                || next.unreconciled_git_ops > 0
                || !next.live_writers.is_empty();
            if next.state == FenceState::Established
                && (!next.legacy_stopped || unresolved_authority)
            {
                stop_outcome(&next)
            } else {
                FenceOutcome::Scanned { clean }
            }
        }
        FenceEvent::LegacyCreateClaim { id, by: _ } => {
            next.clean_scan_after_stop = false;
            if next.state == FenceState::Established {
                FenceOutcome::CreateRejected
            } else {
                next.legacy_claims.entry(id.clone()).or_insert(false);
                FenceOutcome::CreateAccepted
            }
        }
        FenceEvent::Establish => {
            next.state = FenceState::Established;
            stop_outcome(&next)
        }
        FenceEvent::StopLegacy => {
            next.legacy_stopped = true;
            next.clean_scan_after_stop = false;
            FenceOutcome::Stopped
        }
        FenceEvent::WriterWrite { writer } => {
            if next.state == FenceState::Established {
                FenceOutcome::WriteRejected
            } else {
                next.live_writers.insert(writer.clone());
                FenceOutcome::Scanned { clean: false }
            }
        }
        FenceEvent::WriterRestart { writer } => {
            next.live_writers.insert(writer.clone());
            next.clean_scan_after_stop = false;
            if next.state == FenceState::Established {
                // Keep the StopLegacy marker so a later refusal can distinguish
                // "stopped, then restarted" from "never stopped". The live writer
                // blocks deletion until WriterStopped, and the cleared scan requires
                // a fresh AuthorityScan.
                FenceOutcome::WriteRejected
            } else {
                FenceOutcome::Scanned { clean: false }
            }
        }
        FenceEvent::WriterStopped { writer } => {
            next.live_writers.remove(writer);
            FenceOutcome::Stopped
        }
        FenceEvent::AttemptSettled => {
            next.pending_attempts = next.pending_attempts.saturating_sub(1);
            FenceOutcome::Scanned {
                clean: is_clean(&next),
            }
        }
        FenceEvent::GitOpReconciled => {
            next.unreconciled_git_ops = next.unreconciled_git_ops.saturating_sub(1);
            FenceOutcome::Scanned {
                clean: is_clean(&next),
            }
        }
        FenceEvent::RequestDestructiveDelete => match delete_refusal(&next) {
            Some(refusal) => FenceOutcome::DeleteRefused(refusal),
            None => FenceOutcome::DeleteAllowed,
        },
    };
    (next, outcome)
}

fn is_clean(fence: &ReplacementFence) -> bool {
    fence.legacy_claims.values().all(|terminal| *terminal)
        && fence.pending_attempts == 0
        && fence.unreconciled_git_ops == 0
        && fence.live_writers.is_empty()
}

fn stop_outcome(fence: &ReplacementFence) -> FenceOutcome {
    FenceOutcome::Stop {
        non_terminal: fence
            .legacy_claims
            .iter()
            .filter_map(|(id, terminal)| (!terminal).then_some(id.clone()))
            .collect(),
        attempts: fence.pending_attempts,
        git_ops: fence.unreconciled_git_ops,
        writers: fence.live_writers.iter().cloned().collect(),
    }
}

fn delete_refusal(fence: &ReplacementFence) -> Option<DeleteRefusal> {
    if fence.state != FenceState::Established {
        return Some(DeleteRefusal::FenceNotEstablished);
    }
    if fence.legacy_claims.values().any(|terminal| !terminal) {
        return Some(DeleteRefusal::NonTerminalClaims);
    }
    if fence.pending_attempts > 0 {
        return Some(DeleteRefusal::AttemptsPending);
    }
    if fence.unreconciled_git_ops > 0 {
        return Some(DeleteRefusal::GitOpsUnreconciled);
    }
    if !fence.live_writers.is_empty() {
        return Some(DeleteRefusal::WritersAlive);
    }
    if !fence.legacy_stopped {
        return Some(DeleteRefusal::LegacyNotStopped);
    }
    if !fence.clean_scan_after_stop {
        return Some(DeleteRefusal::NoScanAfterStop);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn apply(fence: &ReplacementFence, event: FenceEvent) -> (ReplacementFence, FenceOutcome) {
        fence_apply(fence, &event)
    }

    fn established_fence() -> ReplacementFence {
        let initial = ReplacementFence::default();
        let (scanned, _) = apply(&initial, FenceEvent::AuthorityScan);
        let (established, _) = apply(&scanned, FenceEvent::Establish);
        established
    }

    fn stop(fence: &ReplacementFence) -> ReplacementFence {
        apply(fence, FenceEvent::StopLegacy).0
    }

    #[test]
    fn c9_r1_create_before_fence_seen_by_second_scan() {
        let (scanned, _) = apply(&ReplacementFence::default(), FenceEvent::AuthorityScan);
        let (with_claim, accepted) = apply(
            &scanned,
            FenceEvent::LegacyCreateClaim {
                id: "legacy-claim".into(),
                by: "legacy-writer".into(),
            },
        );
        assert_eq!(accepted, FenceOutcome::CreateAccepted);
        let (established, _) = apply(&with_claim, FenceEvent::Establish);
        let (rescanned, outcome) = apply(&established, FenceEvent::AuthorityScan);
        assert_eq!(
            outcome,
            FenceOutcome::Stop {
                non_terminal: vec!["legacy-claim".into()],
                attempts: 0,
                git_ops: 0,
                writers: vec![],
            }
        );
        assert_eq!(
            apply(&rescanned, FenceEvent::RequestDestructiveDelete).1,
            FenceOutcome::DeleteRefused(DeleteRefusal::NonTerminalClaims)
        );
    }

    #[test]
    fn c9_r1_create_after_fence_fails_closed() {
        let fence = established_fence();
        let (fence, outcome) = apply(
            &fence,
            FenceEvent::LegacyCreateClaim {
                id: "late-claim".into(),
                by: "legacy-writer".into(),
            },
        );
        assert_eq!(outcome, FenceOutcome::CreateRejected);
        assert!(!fence.legacy_claims.contains_key("late-claim"));
    }

    #[test]
    fn c9_r2_writer_blocked_and_no_delete_while_alive() {
        let fence = established_fence();
        let (fence, write_outcome) = apply(
            &fence,
            FenceEvent::WriterWrite {
                writer: "writer-a".into(),
            },
        );
        assert_eq!(write_outcome, FenceOutcome::WriteRejected);
        let (fence, restart_outcome) = apply(
            &fence,
            FenceEvent::WriterRestart {
                writer: "writer-a".into(),
            },
        );
        assert_eq!(restart_outcome, FenceOutcome::WriteRejected);
        assert_eq!(
            apply(&fence, FenceEvent::RequestDestructiveDelete).1,
            FenceOutcome::DeleteRefused(DeleteRefusal::WritersAlive)
        );
    }

    #[test]
    fn c9_delete_requires_post_shutdown_scan() {
        let established = established_fence();
        let stopped = stop(&established);
        assert_eq!(
            apply(&stopped, FenceEvent::RequestDestructiveDelete).1,
            FenceOutcome::DeleteRefused(DeleteRefusal::NoScanAfterStop)
        );

        let (clean_scan, scan_outcome) = apply(&stopped, FenceEvent::AuthorityScan);
        assert_eq!(scan_outcome, FenceOutcome::Scanned { clean: true });
        assert_eq!(
            apply(&clean_scan, FenceEvent::RequestDestructiveDelete).1,
            FenceOutcome::DeleteAllowed
        );

        let (restarted, restart_outcome) = apply(
            &clean_scan,
            FenceEvent::WriterRestart {
                writer: "writer-a".into(),
            },
        );
        assert_eq!(restart_outcome, FenceOutcome::WriteRejected);
        let (stopped_writer, _) = apply(
            &restarted,
            FenceEvent::WriterStopped {
                writer: "writer-a".into(),
            },
        );
        assert_eq!(
            apply(&stopped_writer, FenceEvent::RequestDestructiveDelete).1,
            FenceOutcome::DeleteRefused(DeleteRefusal::NoScanAfterStop)
        );

        assert_eq!(
            apply(&established, FenceEvent::RequestDestructiveDelete).1,
            FenceOutcome::DeleteRefused(DeleteRefusal::LegacyNotStopped)
        );

        let (stopped_before_establish, _) =
            apply(&ReplacementFence::default(), FenceEvent::StopLegacy);
        let (scanned_before_establish, _) =
            apply(&stopped_before_establish, FenceEvent::AuthorityScan);
        let (established_after_scan, _) = apply(&scanned_before_establish, FenceEvent::Establish);
        assert_eq!(
            apply(
                &established_after_scan,
                FenceEvent::RequestDestructiveDelete
            )
            .1,
            FenceOutcome::DeleteAllowed
        );

        let stopped = stop(&established);
        let (clean_scan, _) = apply(&stopped, FenceEvent::AuthorityScan);
        let (after_rejected_write, write_outcome) = apply(
            &clean_scan,
            FenceEvent::WriterWrite {
                writer: "writer-a".into(),
            },
        );
        assert_eq!(write_outcome, FenceOutcome::WriteRejected);
        assert_eq!(
            apply(&after_rejected_write, FenceEvent::RequestDestructiveDelete).1,
            FenceOutcome::DeleteAllowed
        );
    }

    #[test]
    fn fence_stop_and_delete_report_attempts_and_git_operations() {
        let mut fence = ReplacementFence {
            pending_attempts: 2,
            unreconciled_git_ops: 3,
            ..ReplacementFence::default()
        };
        fence.live_writers.insert("writer-a".into());
        let (established, outcome) = apply(&fence, FenceEvent::Establish);
        assert_eq!(
            outcome,
            FenceOutcome::Stop {
                non_terminal: vec![],
                attempts: 2,
                git_ops: 3,
                writers: vec!["writer-a".into()],
            }
        );

        let mut attempts_pending = established.clone();
        attempts_pending.pending_attempts = 1;
        attempts_pending.unreconciled_git_ops = 0;
        attempts_pending.live_writers.clear();
        attempts_pending.legacy_stopped = true;
        attempts_pending.clean_scan_after_stop = true;
        assert_eq!(
            apply(&attempts_pending, FenceEvent::RequestDestructiveDelete).1,
            FenceOutcome::DeleteRefused(DeleteRefusal::AttemptsPending)
        );
        let (settled, _) = apply(&attempts_pending, FenceEvent::AttemptSettled);
        assert_eq!(settled.pending_attempts, 0);
        assert_eq!(
            apply(&settled, FenceEvent::RequestDestructiveDelete).1,
            FenceOutcome::DeleteAllowed
        );

        let mut git_ops_unreconciled = established;
        git_ops_unreconciled.pending_attempts = 0;
        git_ops_unreconciled.unreconciled_git_ops = 1;
        git_ops_unreconciled.live_writers.clear();
        git_ops_unreconciled.legacy_stopped = true;
        git_ops_unreconciled.clean_scan_after_stop = true;
        assert_eq!(
            apply(&git_ops_unreconciled, FenceEvent::RequestDestructiveDelete).1,
            FenceOutcome::DeleteRefused(DeleteRefusal::GitOpsUnreconciled)
        );
        let (reconciled, _) = apply(&git_ops_unreconciled, FenceEvent::GitOpReconciled);
        assert_eq!(reconciled.unreconciled_git_ops, 0);
        assert_eq!(
            apply(&reconciled, FenceEvent::RequestDestructiveDelete).1,
            FenceOutcome::DeleteAllowed
        );
    }
}
