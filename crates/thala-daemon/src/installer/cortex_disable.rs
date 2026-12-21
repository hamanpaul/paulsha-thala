//! cortex 停用清冊與純函式計畫。
use super::cortex_inventory::{is_canonical, is_protected_or_ancestor, EntrypointDisableRecord};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DisableInventoryRecord {
    pub schema_version: u32,
    pub entries: Vec<DisableEntryRecord>,
    pub protected_paths: Vec<String>,
    pub content_checks: Vec<ContentCheckRecord>,
    pub legacy_command_fragments: Vec<String>,
    pub migrated_since_unix: i64,
    pub cortex_command_marker: String,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContentCheckRecord {
    pub path: String,
    pub forbidden: Vec<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DisableEntryRecord {
    pub id: String,
    pub entrypoint: EntrypointDisableRecord,
    pub kind: DisableEntryKind,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum DisableEntryKind {
    UserTimer {
        unit: String,
        wants: String,
        service: String,
    },
    UserService {
        unit: String,
        wants: Option<String>,
    },
    ProgramCopy {
        path: String,
        directory: bool,
    },
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DisableError {
    Invalid(String),
    Missing(String),
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DisableStepRecord {
    ContentCheck(String),
    LegacyProcesses,
    StopDisable(String),
    Restrict(String),
    StopCortexProcesses,
    Verify(String),
}

pub fn validate_disable_inventory(inventory: &DisableInventoryRecord) -> Result<(), DisableError> {
    if inventory.schema_version != 1 {
        return Err(DisableError::Invalid("schema_version".into()));
    }
    if inventory.cortex_command_marker.trim().is_empty()
        || inventory
            .legacy_command_fragments
            .iter()
            .any(|s| s.trim().is_empty())
    {
        return Err(DisableError::Invalid("程序規則".into()));
    }
    if inventory.protected_paths.iter().any(|p| !is_canonical(p))
        || inventory
            .content_checks
            .iter()
            .any(|c| !is_canonical(&c.path) || c.forbidden.iter().any(|s| s.is_empty()))
    {
        return Err(DisableError::Invalid("路徑或內容規則".into()));
    }
    let mut ids = HashSet::new();
    let mut units = HashSet::new();
    for e in &inventory.entries {
        if e.id.trim().is_empty()
            || !ids.insert(&e.id)
            || [
                &e.entrypoint.block_method,
                &e.entrypoint.applicable_identities,
                &e.entrypoint.verify_method,
            ]
            .iter()
            .any(|s| s.trim().is_empty())
        {
            return Err(DisableError::Invalid(e.id.clone()));
        }
        match &e.kind {
            DisableEntryKind::UserTimer { unit, wants, .. } => {
                if unit.is_empty() || !is_canonical(wants) || !units.insert(unit) {
                    return Err(DisableError::Invalid(e.id.clone()));
                }
            }
            DisableEntryKind::UserService { unit, wants } => {
                if unit.is_empty()
                    || wants.as_ref().is_some_and(|p| !is_canonical(p))
                    || !units.insert(unit)
                {
                    return Err(DisableError::Invalid(e.id.clone()));
                }
            }
            DisableEntryKind::ProgramCopy { path, .. } => {
                if !is_canonical(path) || is_protected_or_ancestor(path, &inventory.protected_paths)
                {
                    return Err(DisableError::Invalid(e.id.clone()));
                }
            }
        }
    }
    for e in &inventory.entries {
        if let DisableEntryKind::UserTimer { service, .. } = &e.kind {
            if !inventory.entries.iter().any(|s| matches!(&s.kind, DisableEntryKind::UserService { unit, .. } if unit == service)) { return Err(DisableError::Invalid(e.id.clone())); }
        }
    }
    Ok(())
}
pub fn disable_plan(
    inventory: &DisableInventoryRecord,
) -> Result<Vec<DisableStepRecord>, DisableError> {
    validate_disable_inventory(inventory)?;
    let mut steps: Vec<_> = inventory
        .content_checks
        .iter()
        .map(|c| DisableStepRecord::ContentCheck(c.path.clone()))
        .collect();
    steps.push(DisableStepRecord::LegacyProcesses);
    let mut emitted = HashSet::new();
    for e in &inventory.entries {
        if matches!(e.kind, DisableEntryKind::UserTimer { .. }) {
            steps.push(DisableStepRecord::StopDisable(e.id.clone()));
        }
    }
    for e in &inventory.entries {
        if let DisableEntryKind::UserTimer { service, .. } = &e.kind {
            if let Some(s) = inventory.entries.iter().find(|s| matches!(&s.kind, DisableEntryKind::UserService { unit, .. } if unit == service)) { if emitted.insert(&s.id) { steps.push(DisableStepRecord::StopDisable(s.id.clone())); } }
        }
    }
    for e in &inventory.entries {
        if matches!(e.kind, DisableEntryKind::UserService { .. }) && emitted.insert(&e.id) {
            steps.push(DisableStepRecord::StopDisable(e.id.clone()));
        }
    }
    for e in &inventory.entries {
        if matches!(e.kind, DisableEntryKind::ProgramCopy { .. }) {
            steps.push(DisableStepRecord::Restrict(e.id.clone()));
        }
    }
    steps.push(DisableStepRecord::StopCortexProcesses);
    steps.extend(
        inventory
            .entries
            .iter()
            .map(|e| DisableStepRecord::Verify(e.id.clone())),
    );
    Ok(steps)
}
#[derive(Debug, Clone)]
pub struct UnitFacts {
    pub unit_file_state: String,
    pub active_state: String,
    pub wants_exists: Option<bool>,
}
#[derive(Debug, Clone)]
pub struct CopyFacts {
    pub mode: u32,
    pub identity: String,
    pub import_succeeds: bool,
}
#[derive(Debug, Clone)]
pub struct ProcessRecord {
    pub pid: u32,
    pub started_unix: i64,
    pub command_line: String,
}
#[derive(Debug, Clone)]
pub struct DisableFacts {
    pub units: HashMap<String, UnitFacts>,
    pub copies: HashMap<String, CopyFacts>,
    pub processes: Vec<ProcessRecord>,
    pub content_hits: HashMap<String, Vec<String>>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BlockReason {
    Content(String),
    LegacyProcess(u32),
}
#[derive(Debug, Clone)]
pub struct DisableEvaluation {
    pub blockers: Vec<BlockReason>,
    pub entries: Vec<(String, bool)>,
    pub stop_processes: Vec<ProcessRecord>,
}
pub fn evaluate_disable(
    inventory: &DisableInventoryRecord,
    facts: &DisableFacts,
) -> Result<DisableEvaluation, DisableError> {
    validate_disable_inventory(inventory)?;
    let mut blockers = Vec::new();
    for c in &inventory.content_checks {
        let hits = facts
            .content_hits
            .get(&c.path)
            .ok_or_else(|| DisableError::Missing(c.path.clone()))?;
        if !hits.is_empty() {
            blockers.push(BlockReason::Content(c.path.clone()));
        }
    }
    let mut stop_processes = Vec::new();
    for p in &facts.processes {
        if p.started_unix < inventory.migrated_since_unix
            && inventory
                .legacy_command_fragments
                .iter()
                .any(|s| p.command_line.contains(s))
        {
            blockers.push(BlockReason::LegacyProcess(p.pid));
        } else if p.command_line.contains(&inventory.cortex_command_marker) {
            stop_processes.push(p.clone());
        }
    }
    let mut entries = Vec::new();
    for e in &inventory.entries {
        let disabled = match &e.kind {
            DisableEntryKind::UserTimer { unit, .. }
            | DisableEntryKind::UserService { unit, .. } => {
                let f = facts
                    .units
                    .get(unit)
                    .ok_or_else(|| DisableError::Missing(unit.clone()))?;
                let has_wants = match &e.kind {
                    DisableEntryKind::UserTimer { .. } => true,
                    DisableEntryKind::UserService { wants, .. } => wants.is_some(),
                    _ => false,
                };
                let wants = if has_wants {
                    f.wants_exists
                        .ok_or_else(|| DisableError::Missing(unit.clone()))?
                } else {
                    false
                };
                matches!(
                    f.unit_file_state.as_str(),
                    "disabled" | "static" | "indirect" | "masked" | "not-found"
                ) && f.active_state == "inactive"
                    && !wants
            }
            DisableEntryKind::ProgramCopy { path, .. } => {
                let f = facts
                    .copies
                    .get(path)
                    .ok_or_else(|| DisableError::Missing(path.clone()))?;
                if f.identity.is_empty() {
                    return Err(DisableError::Missing(path.clone()));
                }
                f.mode & 0o7777 == 0 && !f.import_succeeds
            }
        };
        entries.push((e.id.clone(), disabled));
    }
    Ok(DisableEvaluation {
        blockers,
        entries,
        stop_processes,
    })
}
#[derive(Debug, Clone)]
pub struct OriginalUnitRecord {
    pub id: String,
    pub enabled: bool,
    pub active: bool,
}
#[derive(Debug, Clone)]
pub struct OriginalCopyRecord {
    pub id: String,
    pub mode: u32,
    pub identity: String,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RestoreStepRecord {
    RestoreMode {
        id: String,
        mode: u32,
        identity: String,
    },
    Enable(String),
    Start(String),
}
pub fn restore_plan(
    units: &[OriginalUnitRecord],
    copies: &[OriginalCopyRecord],
) -> Vec<RestoreStepRecord> {
    let mut result = Vec::new();
    for c in copies.iter().rev() {
        result.push(RestoreStepRecord::RestoreMode {
            id: c.id.clone(),
            mode: c.mode,
            identity: c.identity.clone(),
        });
    }
    result.extend(
        units
            .iter()
            .rev()
            .filter(|u| u.enabled)
            .map(|u| RestoreStepRecord::Enable(u.id.clone())),
    );
    result.extend(
        units
            .iter()
            .rev()
            .filter(|u| u.active)
            .map(|u| RestoreStepRecord::Start(u.id.clone())),
    );
    result
}
