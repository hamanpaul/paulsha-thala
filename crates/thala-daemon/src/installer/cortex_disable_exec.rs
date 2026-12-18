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
