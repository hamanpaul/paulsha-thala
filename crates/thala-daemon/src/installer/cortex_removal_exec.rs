//! 移除操作的意圖與完成紀錄。
use super::cortex_removal::RemovalActionRecord;
use std::collections::HashMap;

/// 每個操作的意圖必須先於其完成紀錄。
pub trait RemovalJournalPort {
    fn intent(&self, id: &str, action: &RemovalActionRecord) -> Result<bool, String>;
    fn completed(&self, id: &str, action: &RemovalActionRecord) -> Result<bool, String>;
    fn record_intent(&mut self, id: &str, action: &RemovalActionRecord) -> Result<(), String>;
    fn record_completed(&mut self, id: &str, action: &RemovalActionRecord) -> Result<(), String>;
}

/// 測試用記憶體 journal；恢復權限與刪除各有獨立紀錄。
#[derive(Default)]
pub struct MemoryRemovalJournalRecord {
    entries: HashMap<(String, bool), bool>,
}

fn key(id: &str, action: &RemovalActionRecord) -> (String, bool) {
    (id.to_owned(), matches!(action, RemovalActionRecord::Remove))
}

impl RemovalJournalPort for MemoryRemovalJournalRecord {
    fn intent(&self, id: &str, action: &RemovalActionRecord) -> Result<bool, String> {
        Ok(self.entries.contains_key(&key(id, action)))
    }
    fn completed(&self, id: &str, action: &RemovalActionRecord) -> Result<bool, String> {
        Ok(self.entries.get(&key(id, action)).copied().unwrap_or(false))
    }
    fn record_intent(&mut self, id: &str, action: &RemovalActionRecord) -> Result<(), String> {
        self.entries.entry(key(id, action)).or_insert(false);
        Ok(())
    }
    fn record_completed(&mut self, id: &str, action: &RemovalActionRecord) -> Result<(), String> {
        *self.entries.get_mut(&key(id, action)).ok_or("缺少意圖")? = true;
        Ok(())
    }
}
