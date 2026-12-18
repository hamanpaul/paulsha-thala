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
    use super::cortex_disable::{self, CopyFacts, DisableEntryKind, DisableFacts, ProcessRecord};
    cortex_disable::validate_disable_inventory(inventory).map_err(|e| format!("{e:?}"))?;
    let mut facts = DisableFacts {
        units: HashMap::new(),
        copies: HashMap::new(),
        processes: host
            .processes()?
            .into_iter()
            .map(|p| ProcessRecord {
                pid: p.pid,
                started_unix: p.started_unix,
                command_line: p.command_line,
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
    cortex_disable::evaluate_disable(inventory, &facts).map_err(|e| format!("{e:?}"))
}
