use crate::digest::Digest;
use crate::ids::{BudgetId, BuildId, Seq};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ReleaseId(pub String);

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct PromotionId(pub String);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BuildFlavorKind {
    Release,
    TestSupport,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReleaseManifestRecord {
    pub format_version: u32,
    pub release: ReleaseId,
    pub source_tree: Option<BuildId>,
    pub binary_sha256: Digest,
    pub schema_version: u32,
    pub daemon_protocol: u32,
    pub monitor_wire: u32,
    pub envelope_format: u32,
    pub terminal_contract: u32,
    pub stage_contract: u32,
    pub build_flavor: BuildFlavorKind,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeContractFacts {
    pub daemon_protocol: u32,
    pub monitor_wire: u32,
    pub daemon_schema_min: u32,
    pub daemon_schema_max: u32,
    pub db_schema_version: u32,
    pub running_envelope_formats: BTreeSet<u32>,
    pub running_terminal_contracts: BTreeSet<u32>,
    pub current_stage_contract: u32,
    pub active_jobs: u32,
    pub pending_git_operations: u32,
    pub drain_gate_active: bool,
    pub daemon_build_flavor: BuildFlavorKind,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReleaseIncompatReason {
    SourceTreeUnknown,
    TestSupportBuild,
    SchemaBeyondDaemonRange { release: u32, daemon_max: u32 },
    SchemaOlderThanDb { release: u32, db: u32 },
    MigrationRequired { from: u32, to: u32 },
    DaemonProtocol { release: u32, daemon: u32 },
    MonitorWire { release: u32, daemon: u32 },
    EnvelopeFormat { format: u32 },
    TerminalContract { contract: u32 },
    StageContract { release: u32, current: u32 },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReleaseCompatVerdict {
    HotSwitch,
    DrainThenSwitch { migration: Option<(u32, u32)> },
    RequiresImageUpgrade(Vec<ReleaseIncompatReason>),
    Refused(Vec<ReleaseIncompatReason>),
}

pub fn release_compat(
    manifest: &ReleaseManifestRecord,
    facts: &RuntimeContractFacts,
) -> ReleaseCompatVerdict {
    if manifest.source_tree.is_none() {
        return ReleaseCompatVerdict::Refused(vec![ReleaseIncompatReason::SourceTreeUnknown]);
    }
    if facts.daemon_build_flavor == BuildFlavorKind::Release
        && manifest.build_flavor == BuildFlavorKind::TestSupport
    {
        return ReleaseCompatVerdict::Refused(vec![ReleaseIncompatReason::TestSupportBuild]);
    }
    if manifest.daemon_protocol != facts.daemon_protocol {
        return ReleaseCompatVerdict::RequiresImageUpgrade(vec![
            ReleaseIncompatReason::DaemonProtocol {
                release: manifest.daemon_protocol,
                daemon: facts.daemon_protocol,
            },
        ]);
    }
    if manifest.monitor_wire != facts.monitor_wire {
        return ReleaseCompatVerdict::RequiresImageUpgrade(vec![
            ReleaseIncompatReason::MonitorWire {
                release: manifest.monitor_wire,
                daemon: facts.monitor_wire,
            },
        ]);
    }
    if !(facts.daemon_schema_min..=facts.daemon_schema_max).contains(&manifest.schema_version) {
        return ReleaseCompatVerdict::RequiresImageUpgrade(vec![
            ReleaseIncompatReason::SchemaBeyondDaemonRange {
                release: manifest.schema_version,
                daemon_max: facts.daemon_schema_max,
            },
        ]);
    }
    if manifest.schema_version < facts.db_schema_version {
        return ReleaseCompatVerdict::Refused(vec![ReleaseIncompatReason::SchemaOlderThanDb {
            release: manifest.schema_version,
            db: facts.db_schema_version,
        }]);
    }

    let needs_drain = manifest.stage_contract != facts.current_stage_contract
        || facts
            .running_envelope_formats
            .iter()
            .any(|format| *format != manifest.envelope_format)
        || facts
            .running_terminal_contracts
            .iter()
            .any(|contract| *contract != manifest.terminal_contract);
    let migration = (manifest.schema_version > facts.db_schema_version)
        .then_some((facts.db_schema_version, manifest.schema_version));
    if needs_drain || migration.is_some() {
        ReleaseCompatVerdict::DrainThenSwitch { migration }
    } else {
        ReleaseCompatVerdict::HotSwitch
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PromotionStateKind {
    Requested,
    WaitingDrain,
    BackedUp,
    Switched,
    Healthy,
    RollingBack,
    RolledBack,
    Refused,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReleasePromotionRecord {
    pub id: PromotionId,
    pub from: Option<ReleaseId>,
    pub to: ReleaseId,
    pub approved_sha256: Digest,
    pub origin: String,
    pub state: PromotionStateKind,
    pub backup: Option<String>,
    pub backup_sha256: Option<Digest>,
    pub reason: Option<String>,
    pub requested_seq: Seq,
    pub updated_seq: Seq,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PromotionEvent {
    Rehashed { sha256: Digest },
    CompatEvaluated(ReleaseCompatVerdict),
    DrainSatisfied,
    BackupWritten { path: String },
    BackupFailed { detail: String },
    CurrentSwitched,
    CoreHealthy { build: Option<BuildId> },
    CoreUnhealthy { detail: String },
    RollbackCompleted,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PromotionOutcome {
    Continue,
    WaitForDrain,
    SwitchNow,
    RestartCore,
    RollBack { restore_backup: bool },
    Finished,
    Refused { reason: String },
}

pub fn promotion_next(
    record: &ReleasePromotionRecord,
    event: &PromotionEvent,
) -> (ReleasePromotionRecord, PromotionOutcome) {
    let mut next = record.clone();
    let outcome = match event {
        PromotionEvent::Rehashed { sha256 } if sha256 != &record.approved_sha256 => {
            next.state = PromotionStateKind::Refused;
            next.reason = Some("approved_sha256_mismatch".into());
            PromotionOutcome::Refused {
                reason: "approved_sha256_mismatch".into(),
            }
        }
        PromotionEvent::Rehashed { .. } => PromotionOutcome::Continue,
        PromotionEvent::CompatEvaluated(ReleaseCompatVerdict::Refused(reasons)) => {
            let reason = format!("incompatible:{reasons:?}");
            next.state = PromotionStateKind::Refused;
            next.reason = Some(reason.clone());
            PromotionOutcome::Refused { reason }
        }
        PromotionEvent::CompatEvaluated(ReleaseCompatVerdict::RequiresImageUpgrade(reasons)) => {
            let reason = format!("requires_image_upgrade:{reasons:?}");
            next.state = PromotionStateKind::Refused;
            next.reason = Some(reason.clone());
            PromotionOutcome::Refused { reason }
        }
        PromotionEvent::CompatEvaluated(ReleaseCompatVerdict::DrainThenSwitch { .. }) => {
            next.state = PromotionStateKind::WaitingDrain;
            PromotionOutcome::WaitForDrain
        }
        PromotionEvent::CompatEvaluated(ReleaseCompatVerdict::HotSwitch) => {
            PromotionOutcome::SwitchNow
        }
        PromotionEvent::DrainSatisfied => PromotionOutcome::Continue,
        PromotionEvent::BackupWritten { path } => {
            next.backup = Some(path.clone());
            next.state = PromotionStateKind::BackedUp;
            PromotionOutcome::SwitchNow
        }
        PromotionEvent::BackupFailed { detail } => {
            next.state = PromotionStateKind::Refused;
            next.reason = Some(detail.clone());
            PromotionOutcome::Refused {
                reason: detail.clone(),
            }
        }
        PromotionEvent::CurrentSwitched => {
            next.state = PromotionStateKind::Switched;
            PromotionOutcome::RestartCore
        }
        PromotionEvent::CoreHealthy { .. } => {
            next.state = PromotionStateKind::Healthy;
            PromotionOutcome::Finished
        }
        PromotionEvent::CoreUnhealthy { detail } => {
            next.state = PromotionStateKind::RollingBack;
            next.reason = Some(detail.clone());
            PromotionOutcome::RollBack {
                restore_backup: record.backup.is_some(),
            }
        }
        PromotionEvent::RollbackCompleted => {
            next.state = PromotionStateKind::RolledBack;
            PromotionOutcome::Finished
        }
    };
    (next, outcome)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DispatchGateReason {
    Drain,
    DiskCritical,
    ReleaseSwitch,
    IntakeClosed,
    HostDiskLow,
    DockerApiReachable,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DispatchGateRecord {
    pub reason: DispatchGateReason,
    pub opened_seq: Seq,
    pub closed_seq: Option<Seq>,
    pub detail: String,
}

pub fn launch_allowed(gates: &[DispatchGateRecord]) -> bool {
    !gates
        .iter()
        .any(|gate| gate.closed_seq.is_none() && gate.reason != DispatchGateReason::IntakeClosed)
}

pub fn git_effects_allowed(gates: &[DispatchGateRecord]) -> bool {
    !gates
        .iter()
        .any(|gate| gate.reason == DispatchGateReason::ReleaseSwitch && gate.closed_seq.is_none())
}

pub fn submit_allowed(gates: &[DispatchGateRecord], existing_claims: u32, smoke: bool) -> bool {
    if gates
        .iter()
        .any(|gate| gate.reason == DispatchGateReason::ReleaseSwitch && gate.closed_seq.is_none())
    {
        return false;
    }
    !gates
        .iter()
        .any(|gate| gate.reason == DispatchGateReason::IntakeClosed && gate.closed_seq.is_none())
        || (smoke && existing_claims == 0)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SchemaRangeRecord {
    pub readable_min: u32,
    pub readable_max: u32,
    pub writable_min: u32,
    pub writable_max: u32,
    pub migrates_to: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SchemaOpenVerdict {
    ReadWrite,
    ReadOnly,
    NeedsMigration { db: u32, target: u32 },
    TooNew { db: u32, max_known: u32 },
}

pub fn schema_open_verdict(
    range: &SchemaRangeRecord,
    db_version: u32,
    compat: Option<(u32, u32)>,
) -> SchemaOpenVerdict {
    if db_version > range.readable_max {
        return match compat {
            Some((min_reader, min_writer)) if range.readable_max >= min_reader => {
                if range.writable_max >= min_writer {
                    SchemaOpenVerdict::ReadWrite
                } else {
                    SchemaOpenVerdict::ReadOnly
                }
            }
            _ => SchemaOpenVerdict::TooNew {
                db: db_version,
                max_known: range.readable_max,
            },
        };
    }
    if db_version < range.readable_min {
        if let Some(target) = range.migrates_to.filter(|target| *target > db_version) {
            return SchemaOpenVerdict::NeedsMigration {
                db: db_version,
                target,
            };
        }
        return SchemaOpenVerdict::TooNew {
            db: db_version,
            max_known: range.readable_max,
        };
    }
    if db_version < range.writable_min {
        return SchemaOpenVerdict::ReadOnly;
    }
    if db_version > range.writable_max {
        SchemaOpenVerdict::ReadOnly
    } else {
        SchemaOpenVerdict::ReadWrite
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReleaseRequestKind {
    Install,
    Promote,
    Rollback,
    AdoptImage,
    ManualRestore,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReleaseRequestRecord {
    pub kind: ReleaseRequestKind,
    pub release: Option<ReleaseId>,
    pub source_path: Option<String>,
    pub expect_source_tree: Option<BuildId>,
    pub approved_sha256: Option<Digest>,
    pub origin: String,
    pub requested_seq: Seq,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct VolumeSetKey(pub String);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VolumeSetStateKind {
    Initializing,
    Complete,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VolumeSetRecord {
    pub format_version: u32,
    pub key: VolumeSetKey,
    pub state: VolumeSetStateKind,
    pub created_unix: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VolumeSetVerdict {
    FreshInit,
    ResumeInit { key: VolumeSetKey },
    Ready,
    Refuse { detail: String },
}

pub fn volume_set_verdict(
    files: &[(crate::projection::VolumeKind, Option<VolumeSetRecord>)],
    volume_nonempty: &[(crate::projection::VolumeKind, bool)],
    db_user_version: Option<u32>,
    db_key: Option<&VolumeSetKey>,
) -> VolumeSetVerdict {
    use crate::projection::VolumeKind::{Claim, Git, Releases, State};
    let expected = [State, Git, Claim, Releases];
    if files.len() != expected.len()
        || expected
            .iter()
            .any(|kind| !files.iter().any(|(found, _)| found == kind))
        || volume_nonempty.len() != expected.len()
        || expected
            .iter()
            .any(|kind| !volume_nonempty.iter().any(|(found, _)| found == kind))
    {
        return VolumeSetVerdict::Refuse {
            detail: "volume_set_incomplete".into(),
        };
    }
    let records: Vec<_> = files
        .iter()
        .filter_map(|(_, record)| record.as_ref())
        .collect();
    if records.is_empty() {
        if db_user_version.is_none()
            && db_key.is_none()
            && volume_nonempty.iter().all(|(_, nonempty)| !nonempty)
        {
            return VolumeSetVerdict::FreshInit;
        }
        return VolumeSetVerdict::Refuse {
            detail: "missing_volume_set_records".into(),
        };
    }
    let key = records[0].key.clone();
    if records.iter().any(|record| record.key != key) || db_key.is_some_and(|db| db != &key) {
        return VolumeSetVerdict::Refuse {
            detail: "volume_set_key_mismatch".into(),
        };
    }
    if expected.iter().any(|kind| {
        files
            .iter()
            .any(|(found, record)| found == kind && record.is_none())
            && volume_nonempty
                .iter()
                .any(|(found, nonempty)| found == kind && *nonempty)
    }) {
        return VolumeSetVerdict::Refuse {
            detail: "missing_record_volume_nonempty".into(),
        };
    }
    if records
        .iter()
        .any(|record| record.state == VolumeSetStateKind::Complete)
        && (matches!(db_user_version, None | Some(0)) || db_key != Some(&key))
    {
        return VolumeSetVerdict::Refuse {
            detail: "complete_volume_set_without_db_identity".into(),
        };
    }
    if records
        .iter()
        .all(|record| record.state == VolumeSetStateKind::Complete)
        && records.len() == expected.len()
        && db_user_version.is_some_and(|version| version >= 1)
        && db_key == Some(&key)
    {
        return VolumeSetVerdict::Ready;
    }
    if db_user_version.is_some_and(|version| version >= 1) && db_key.is_none() {
        return VolumeSetVerdict::Refuse {
            detail: "database_volume_set_key_missing".into(),
        };
    }
    if (matches!(db_user_version, None | Some(0)) || db_key.is_some())
        && (db_key.is_some_and(|db| db == &key)
            || (db_key.is_none()
                && records
                    .iter()
                    .all(|r| r.state == VolumeSetStateKind::Initializing)))
    {
        VolumeSetVerdict::ResumeInit { key }
    } else {
        VolumeSetVerdict::Refuse {
            detail: "volume_set_state_mismatch".into(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InitStateKind {
    Running,
    Backoff,
    RestartsExhausted,
    Stopping,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InitHealthRecord {
    pub format_version: u32,
    pub runtime_instance_id: String,
    pub state: InitStateKind,
    pub daemon_starts: u32,
    pub window_restarts: u32,
    pub last_exit: Option<String>,
    pub updated_unix: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RefreshKind {
    AgentDiscovery,
    CredentialPoll,
    ForgeRefresh,
    DiskSample,
    DockerApiProbe,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RefreshFreshnessRecord {
    pub kind: RefreshKind,
    pub last_ok_unix: Option<u64>,
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReleaseStatusView {
    pub current: Option<ReleaseId>,
    pub previous: Option<ReleaseId>,
    pub current_sha256_prefix: String,
    pub schema_version: u32,
    pub monitor_wire: u32,
    pub promotion: Option<PromotionStateKind>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApiBudgetStatusView {
    pub profile: String,
    pub budget: BudgetId,
    pub limit: crate::budget::Units,
    pub reserved: crate::budget::Units,
    pub settled: crate::budget::Units,
    pub overrun: crate::budget::Units,
    pub remaining: crate::budget::Units,
}
