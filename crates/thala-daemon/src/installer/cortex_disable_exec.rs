//! cortex 停用操作的意圖與結果記錄。
use std::collections::HashMap;

/// 操作前觀察到的原狀。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DisableOriginalRecord {
    /// user unit 原狀。
    Unit { enabled: bool, active: bool },
    /// 程式副本身分與權限。
    Copy { device: u64, inode: u64, mode: u32 },
    /// 無需還原的操作。
    None,
}

/// 停用操作 journal 的介面。
pub trait DisableJournalPort {
    fn record_intent(
        &mut self,
        id: &str,
        step: &str,
        original: DisableOriginalRecord,
    ) -> Result<(), String>;
    fn record_result(&mut self, id: &str, step: &str, observation: String) -> Result<(), String>;
    fn completed(&self, id: &str, step: &str) -> Result<bool, String>;
    fn original(&self, id: &str, step: &str) -> Result<Option<DisableOriginalRecord>, String>;
}

#[derive(Default)]
struct JournalEntry {
    original: Option<DisableOriginalRecord>,
    result: Option<String>,
}

/// 供測試及組裝使用的記憶體 journal。
#[derive(Default)]
pub struct MemoryDisableJournalRecord {
    entries: HashMap<(String, String), JournalEntry>,
}
impl DisableJournalPort for MemoryDisableJournalRecord {
    fn record_intent(
        &mut self,
        id: &str,
        step: &str,
        original: DisableOriginalRecord,
    ) -> Result<(), String> {
        let entry = self.entries.entry((id.into(), step.into())).or_default();
        entry.original.get_or_insert(original);
        Ok(())
    }
    fn record_result(&mut self, id: &str, step: &str, observation: String) -> Result<(), String> {
        let entry = self
            .entries
            .get_mut(&(id.into(), step.into()))
            .ok_or_else(|| "缺少意圖".to_string())?;
        entry.result = Some(observation);
        Ok(())
    }
    fn completed(&self, id: &str, step: &str) -> Result<bool, String> {
        Ok(self
            .entries
            .get(&(id.into(), step.into()))
            .is_some_and(|entry| entry.result.is_some()))
    }
    fn original(&self, id: &str, step: &str) -> Result<Option<DisableOriginalRecord>, String> {
        Ok(self
            .entries
            .get(&(id.into(), step.into()))
            .and_then(|entry| entry.original.clone()))
    }
}

/// 程序的觀察結果；停止前須再次核對原始啟動 ticks。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostProcessRecord {
    pub pid: u32,
    pub uid: u32,
    pub command_line: String,
    pub started_ticks: u64,
    pub started_unix: i64,
}

/// 副本的檔案系統身分與權限。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostCopyRecord {
    pub device: u64,
    pub inode: u64,
    pub mode: u32,
}

/// user unit 的狀態與主要程序。
#[derive(Clone, Debug)]
pub struct HostUnitRecord {
    pub facts: super::cortex_disable::UnitFacts,
    pub main_pid: u32,
}

/// 執行停用及恢復所需的主機操作。
pub trait HostOpsPort {
    fn unit(&mut self, unit: &str, wants: Option<&str>) -> Result<HostUnitRecord, String>;
    fn stop_disable(&mut self, unit: &str) -> Result<(), String>;
    fn enable(&mut self, unit: &str) -> Result<(), String>;
    fn start(&mut self, unit: &str) -> Result<(), String>;
    fn processes(&mut self) -> Result<Vec<HostProcessRecord>, String>;
    /// 必須在送出訊號前核對 pid 的啟動 ticks。
    fn stop_process(&mut self, pid: u32, started_ticks: u64) -> Result<(), String>;
    fn import_succeeds(&mut self, python: &str, module: &str) -> Result<bool, String>;
    fn content_hits(&mut self, path: &str, forbidden: &[String]) -> Result<Vec<String>, String>;
    fn copy(&mut self, path: &str) -> Result<HostCopyRecord, String>;
    /// 核對身分後設定權限，回傳變更前的 mode。
    fn set_copy_mode(
        &mut self,
        path: &str,
        device: u64,
        inode: u64,
        mode: u32,
    ) -> Result<u32, String>;
}

/// 蒐集主機事實，並以清冊的判定函式驗證入口。
pub fn verify_disabled(
    inventory: &super::cortex_disable::DisableInventoryRecord,
    host: &mut impl HostOpsPort,
    probes: &HashMap<String, (String, String)>,
) -> Result<super::cortex_disable::DisableEvaluation, String> {
    Ok(observe_disabled(inventory, host, probes)?.0)
}

fn observe_disabled(
    inventory: &super::cortex_disable::DisableInventoryRecord,
    host: &mut impl HostOpsPort,
    probes: &HashMap<String, (String, String)>,
) -> Result<
    (
        super::cortex_disable::DisableEvaluation,
        Vec<HostProcessRecord>,
    ),
    String,
> {
    use super::cortex_disable::{self, CopyFacts, DisableEntryKind, DisableFacts, ProcessRecord};
    cortex_disable::validate_disable_inventory(inventory).map_err(|e| format!("{e:?}"))?;
    let processes = host.processes()?;
    let mut facts = DisableFacts {
        units: HashMap::new(),
        copies: HashMap::new(),
        processes: processes
            .iter()
            .map(|p| ProcessRecord {
                pid: p.pid,
                started_unix: p.started_unix,
                command_line: p.command_line.clone(),
            })
            .collect(),
        content_hits: HashMap::new(),
    };
    for check in &inventory.content_checks {
        facts.content_hits.insert(
            check.path.clone(),
            host.content_hits(&check.path, &check.forbidden)?,
        );
    }
    for entry in &inventory.entries {
        match &entry.kind {
            DisableEntryKind::UserTimer { unit, wants, .. } => {
                facts
                    .units
                    .insert(unit.clone(), host.unit(unit, Some(wants))?.facts);
            }
            DisableEntryKind::UserService { unit, wants } => {
                facts
                    .units
                    .insert(unit.clone(), host.unit(unit, wants.as_deref())?.facts);
            }
            DisableEntryKind::ProgramCopy { path, .. } => {
                let (python, module) = probes
                    .get(path)
                    .ok_or_else(|| format!("缺少匯入探測：{path}"))?;
                let copy = host.copy(path)?;
                facts.copies.insert(
                    path.clone(),
                    CopyFacts {
                        mode: copy.mode,
                        identity: format!("{}:{}", copy.device, copy.inode),
                        import_succeeds: host.import_succeeds(python, module)?,
                    },
                );
            }
        }
    }
    let evaluation =
        cortex_disable::evaluate_disable(inventory, &facts).map_err(|e| format!("{e:?}"))?;
    Ok((evaluation, processes))
}

/// 完成唯讀前置後依計畫停用入口。
pub fn execute_disable(
    inventory: &super::cortex_disable::DisableInventoryRecord,
    host: &mut impl HostOpsPort,
    journal: &mut impl DisableJournalPort,
    probes: &HashMap<String, (String, String)>,
) -> Result<(), String> {
    use super::cortex_disable::{self, DisableEntryKind, DisableStepRecord};
    let plan = cortex_disable::disable_plan(inventory).map_err(|e| format!("{e:?}"))?;
    let (evaluation, processes) = observe_disabled(inventory, host, probes)?;
    if !evaluation.blockers.is_empty() {
        return Err(format!("前置檢查失敗：{:?}", evaluation.blockers));
    }
    for step in plan {
        match step {
            DisableStepRecord::StopDisable(id) => {
                if journal.completed(&id, "disable")? {
                    continue;
                }
                let entry = inventory
                    .entries
                    .iter()
                    .find(|e| e.id == id)
                    .ok_or("缺少入口")?;
                let (unit, wants) = match &entry.kind {
                    DisableEntryKind::UserTimer { unit, wants, .. } => (unit, Some(wants.as_str())),
                    DisableEntryKind::UserService { unit, wants } => (unit, wants.as_deref()),
                    _ => return Err("單元類型錯誤".into()),
                };
                let before = host.unit(unit, wants)?;
                journal.record_intent(
                    &id,
                    "disable",
                    DisableOriginalRecord::Unit {
                        enabled: before.facts.unit_file_state == "enabled",
                        active: before.facts.active_state == "active",
                    },
                )?;
                host.stop_disable(unit)?;
                let after = host.unit(unit, wants)?;
                let result = verify_disabled(inventory, host, probes)?;
                if !result.entries.iter().any(|(entry, ok)| entry == &id && *ok) {
                    return Err(format!("單元停用驗證失敗：{id}"));
                }
                journal.record_result(&id, "disable", format!("{:?}", after.facts))?;
            }
            DisableStepRecord::Restrict(id) => {
                let entry = inventory
                    .entries
                    .iter()
                    .find(|e| e.id == id)
                    .ok_or("缺少入口")?;
                let DisableEntryKind::ProgramCopy { path, .. } = &entry.kind else {
                    return Err("副本類型錯誤".into());
                };
                let current = host.copy(path)?;
                let original =
                    journal
                        .original(&id, "restrict")?
                        .unwrap_or(DisableOriginalRecord::Copy {
                            device: current.device,
                            inode: current.inode,
                            mode: current.mode,
                        });
                let DisableOriginalRecord::Copy { device, inode, .. } = original else {
                    return Err("副本原狀錯誤".into());
                };
                if (current.device, current.inode) != (device, inode) {
                    return Err(format!("副本身分改變：{id}"));
                }
                if journal.completed(&id, "restrict")? {
                    continue;
                }
                journal.record_intent(&id, "restrict", original)?;
                host.set_copy_mode(path, device, inode, 0)?;
                let after = host.copy(path)?;
                if (after.device, after.inode) != (device, inode) || after.mode & 0o7777 != 0 {
                    return Err(format!("副本停用驗證失敗：{id}"));
                }
                let result = verify_disabled(inventory, host, probes)?;
                if !result.entries.iter().any(|(entry, ok)| entry == &id && *ok) {
                    return Err(format!("副本停用驗證失敗：{id}"));
                }
                journal.record_result(&id, "restrict", format!("{:?}", after))?;
            }
            DisableStepRecord::StopCortexProcesses => {
                let current = host.processes()?;
                for selected in &evaluation.stop_processes {
                    if let Some(process) = processes.iter().find(|p| {
                        p.pid == selected.pid
                            && p.started_unix == selected.started_unix
                            && p.command_line == selected.command_line
                    }) {
                        if !current.iter().any(|p| {
                            p.pid == process.pid && p.started_ticks == process.started_ticks
                        }) {
                            continue;
                        }
                        let id = format!("{}:{}", process.pid, process.started_ticks);
                        if journal.completed(&id, "stop_process")? {
                            continue;
                        }
                        journal.record_intent(&id, "stop_process", DisableOriginalRecord::None)?;
                        host.stop_process(process.pid, process.started_ticks)?;
                        if host.processes()?.iter().any(|p| {
                            p.pid == process.pid && p.started_ticks == process.started_ticks
                        }) {
                            return Err(format!("程序仍在執行：{id}"));
                        }
                        journal.record_result(&id, "stop_process", "已停止".into())?;
                    }
                }
            }
            DisableStepRecord::Verify(id) => {
                let result = verify_disabled(inventory, host, probes)?;
                if !result.blockers.is_empty()
                    || !result.stop_processes.is_empty()
                    || !result.entries.iter().any(|(entry, ok)| entry == &id && *ok)
                {
                    return Err(format!("入口驗證失敗：{id}"));
                }
            }
            DisableStepRecord::ContentCheck(_) | DisableStepRecord::LegacyProcesses => {}
        }
    }
    Ok(())
}

/// 在刪除開始前依 journal 原狀恢復入口。
pub fn restore(
    inventory: &super::cortex_disable::DisableInventoryRecord,
    host: &mut impl HostOpsPort,
    journal: &mut impl DisableJournalPort,
) -> Result<(), String> {
    use super::cortex_disable::{
        self, DisableEntryKind, OriginalCopyRecord, OriginalUnitRecord, RestoreStepRecord,
    };
    cortex_disable::validate_disable_inventory(inventory).map_err(|e| format!("{e:?}"))?;
    let mut units = Vec::new();
    let mut copies = Vec::new();
    // restore_plan 反轉輸入；以停用計畫順序保存原狀。
    for step in cortex_disable::disable_plan(inventory).map_err(|e| format!("{e:?}"))? {
        match step {
            cortex_disable::DisableStepRecord::StopDisable(id) => {
                if let Some(DisableOriginalRecord::Unit { enabled, active }) =
                    journal.original(&id, "disable")?
                {
                    units.push(OriginalUnitRecord {
                        id,
                        enabled,
                        active,
                    });
                }
            }
            cortex_disable::DisableStepRecord::Restrict(id) => {
                if let Some(DisableOriginalRecord::Copy {
                    device,
                    inode,
                    mode,
                }) = journal.original(&id, "restrict")?
                {
                    copies.push(OriginalCopyRecord {
                        id,
                        mode,
                        identity: format!("{device}:{inode}"),
                    });
                }
            }
            _ => {}
        }
    }
    // 已完成的 mode 恢復也須核對身分，避免續跑時啟動已替換的副本。
    for copy in &copies {
        let entry = inventory
            .entries
            .iter()
            .find(|e| e.id == copy.id)
            .ok_or("缺少入口")?;
        let DisableEntryKind::ProgramCopy { path, .. } = &entry.kind else {
            return Err("恢復類型錯誤".into());
        };
        let observed = host.copy(path)?;
        if format!("{}:{}", observed.device, observed.inode) != copy.identity {
            return Err(format!("副本身分改變：{}", copy.id));
        }
    }
    units.reverse();
    for step in cortex_disable::restore_plan(&units, &copies) {
        let (id, name) = match &step {
            RestoreStepRecord::RestoreMode { id, .. } => (id, "restore_mode"),
            RestoreStepRecord::Enable(id) => (id, "enable"),
            RestoreStepRecord::Start(id) => (id, "start"),
        };
        if journal.completed(id, name)? {
            continue;
        }
        let entry = inventory
            .entries
            .iter()
            .find(|e| &e.id == id)
            .ok_or("缺少入口")?;
        match (&step, &entry.kind) {
            (
                RestoreStepRecord::RestoreMode { mode, identity, .. },
                DisableEntryKind::ProgramCopy { path, .. },
            ) => {
                let before = host.copy(path)?;
                if format!("{}:{}", before.device, before.inode) != *identity {
                    return Err(format!("副本身分改變：{id}"));
                }
                journal.record_intent(id, name, DisableOriginalRecord::None)?;
                host.set_copy_mode(path, before.device, before.inode, *mode)?;
                let after = host.copy(path)?;
                if (after.device, after.inode, after.mode) != (before.device, before.inode, *mode) {
                    return Err(format!("副本恢復驗證失敗：{id}"));
                }
                journal.record_result(id, name, format!("{after:?}"))?;
            }
            (
                RestoreStepRecord::Enable(_) | RestoreStepRecord::Start(_),
                DisableEntryKind::UserTimer { unit, wants, .. },
            ) => restore_unit(host, journal, id, name, unit, Some(wants))?,
            (
                RestoreStepRecord::Enable(_) | RestoreStepRecord::Start(_),
                DisableEntryKind::UserService { unit, wants },
            ) => restore_unit(host, journal, id, name, unit, wants.as_deref())?,
            _ => return Err("恢復類型錯誤".into()),
        }
    }
    Ok(())
}

fn restore_unit(
    host: &mut impl HostOpsPort,
    journal: &mut impl DisableJournalPort,
    id: &str,
    step: &str,
    unit: &str,
    wants: Option<&str>,
) -> Result<(), String> {
    journal.record_intent(id, step, DisableOriginalRecord::None)?;
    if step == "enable" {
        host.enable(unit)?;
    } else {
        host.start(unit)?;
    }
    let after = host.unit(unit, wants)?;
    if (step == "enable"
        && (after.facts.unit_file_state != "enabled"
            || wants.is_some() && after.facts.wants_exists != Some(true)))
        || (step == "start" && after.facts.active_state != "active")
    {
        return Err(format!("單元恢復驗證失敗：{id}"));
    }
    journal.record_result(id, step, format!("{:?}", after.facts))
}
