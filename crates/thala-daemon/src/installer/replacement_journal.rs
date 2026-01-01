//! 停用操作使用 Disable，清冊刪除使用 Removal；d1git-b 的 execute_git 使用 Git，
//! 其 id 已帶 git:<種類>: 前綴。同一份 run 可依序建立不同 scope 的 journal。
#![allow(dead_code)]
use super::cortex_disable_exec::{DisableJournalPort, DisableOriginalRecord};
use super::cortex_removal::RemovalActionRecord;
use super::cortex_removal_exec::RemovalJournalPort;
use thala_domain::replacement_fence::{
    InstallerItemKey, InstallerItemScopeKind, InstallerRunRecord,
};

pub(crate) struct ReplacementJournal<'a> {
    run: &'a mut InstallerRunRecord,
    scope: InstallerItemScopeKind,
    persist: &'a mut dyn FnMut(&InstallerRunRecord) -> Result<(), String>,
}

impl<'a> ReplacementJournal<'a> {
    pub(crate) fn new(
        run: &'a mut InstallerRunRecord,
        scope: InstallerItemScopeKind,
        persist: &'a mut dyn FnMut(&InstallerRunRecord) -> Result<(), String>,
    ) -> Result<Self, String> {
        if run.replacement.is_none() {
            return Err("缺少 replacement 紀錄".into());
        }
        Ok(Self {
            run,
            scope,
            persist,
        })
    }
    fn key(&self, id: &str, step: &str) -> InstallerItemKey {
        InstallerItemKey {
            scope: self.scope,
            id: id.into(),
            step: step.into(),
        }
    }
    fn replacement(&self) -> &thala_domain::replacement_fence::InstallerReplacementRecord {
        self.run
            .replacement
            .as_ref()
            .expect("建構時已檢查 replacement")
    }
    fn write_intent(
        &mut self,
        key: InstallerItemKey,
        original: Option<serde_json::Value>,
    ) -> Result<(), String> {
        self.run
            .replacement
            .as_mut()
            .expect("建構時已檢查 replacement")
            .record_item_intent(key, original)?;
        (self.persist)(self.run)
    }
    fn write_result(&mut self, key: &InstallerItemKey, observation: String) -> Result<(), String> {
        self.run
            .replacement
            .as_mut()
            .expect("建構時已檢查 replacement")
            .record_item_result(key, observation)?;
        (self.persist)(self.run)
    }
}
impl DisableJournalPort for ReplacementJournal<'_> {
    fn record_intent(
        &mut self,
        id: &str,
        step: &str,
        original: DisableOriginalRecord,
    ) -> Result<(), String> {
        let original = serde_json::to_value(original).map_err(|e| e.to_string())?;
        self.write_intent(self.key(id, step), Some(original))
    }
    fn record_result(&mut self, id: &str, step: &str, observation: String) -> Result<(), String> {
        self.write_result(&self.key(id, step), observation)
    }
    fn completed(&self, id: &str, step: &str) -> Result<bool, String> {
        Ok(self.replacement().item_completed(&self.key(id, step)))
    }
    fn original(&self, id: &str, step: &str) -> Result<Option<DisableOriginalRecord>, String> {
        self.replacement()
            .item_original(&self.key(id, step))
            .cloned()
            .map(serde_json::from_value)
            .transpose()
            .map_err(|e| e.to_string())
    }
}
fn removal_step(action: &RemovalActionRecord) -> &'static str {
    match action {
        RemovalActionRecord::RestoreMode { .. } => "restore_mode",
        RemovalActionRecord::Remove => "remove",
    }
}
impl RemovalJournalPort for ReplacementJournal<'_> {
    fn intent(&self, id: &str, action: &RemovalActionRecord) -> Result<bool, String> {
        Ok(self
            .replacement()
            .item_intended(&self.key(id, removal_step(action))))
    }
    fn completed(&self, id: &str, action: &RemovalActionRecord) -> Result<bool, String> {
        Ok(self
            .replacement()
            .item_completed(&self.key(id, removal_step(action))))
    }
    fn record_intent(&mut self, id: &str, action: &RemovalActionRecord) -> Result<(), String> {
        self.write_intent(self.key(id, removal_step(action)), None)
    }
    fn record_completed(&mut self, id: &str, action: &RemovalActionRecord) -> Result<(), String> {
        self.write_result(&self.key(id, removal_step(action)), "completed".into())
    }
    fn record_intent_original(
        &mut self,
        id: &str,
        action: &RemovalActionRecord,
        original: serde_json::Value,
    ) -> Result<(), String> {
        self.write_intent(self.key(id, removal_step(action)), Some(original))
    }
    fn original(
        &self,
        id: &str,
        action: &RemovalActionRecord,
    ) -> Result<Option<serde_json::Value>, String> {
        Ok(self
            .replacement()
            .item_original(&self.key(id, removal_step(action)))
            .cloned())
    }
}

/// 從同一份持久 journal 讀取與更新操作紀錄。
pub(crate) struct FileReplacementJournal {
    path: std::path::PathBuf,
}

impl FileReplacementJournal {
    pub(crate) fn new(path: std::path::PathBuf) -> Self {
        Self { path }
    }

    fn with_journal<T>(
        &self,
        scope: InstallerItemScopeKind,
        operation: impl FnOnce(&mut ReplacementJournal<'_>) -> Result<T, String>,
    ) -> Result<T, String> {
        let mut run = super::host::read_json(&self.path).map_err(|e| e.to_string())?;
        let mut persist = |run: &InstallerRunRecord| {
            super::host::atomic_json(&self.path, run).map_err(|e| e.to_string())
        };
        let mut journal = ReplacementJournal::new(&mut run, scope, &mut persist)?;
        operation(&mut journal)
    }

    fn removal_scope(id: &str) -> InstallerItemScopeKind {
        if id.starts_with("git:") {
            InstallerItemScopeKind::Git
        } else {
            InstallerItemScopeKind::Removal
        }
    }
}

impl DisableJournalPort for FileReplacementJournal {
    fn record_intent(
        &mut self,
        id: &str,
        step: &str,
        original: DisableOriginalRecord,
    ) -> Result<(), String> {
        self.with_journal(InstallerItemScopeKind::Disable, |journal| {
            DisableJournalPort::record_intent(journal, id, step, original)
        })
    }
    fn record_result(&mut self, id: &str, step: &str, observation: String) -> Result<(), String> {
        self.with_journal(InstallerItemScopeKind::Disable, |journal| {
            DisableJournalPort::record_result(journal, id, step, observation)
        })
    }
    fn completed(&self, id: &str, step: &str) -> Result<bool, String> {
        self.with_journal(InstallerItemScopeKind::Disable, |journal| {
            DisableJournalPort::completed(journal, id, step)
        })
    }
    fn original(&self, id: &str, step: &str) -> Result<Option<DisableOriginalRecord>, String> {
        self.with_journal(InstallerItemScopeKind::Disable, |journal| {
            DisableJournalPort::original(journal, id, step)
        })
    }
}
impl RemovalJournalPort for FileReplacementJournal {
    fn intent(&self, id: &str, action: &RemovalActionRecord) -> Result<bool, String> {
        self.with_journal(Self::removal_scope(id), |journal| {
            RemovalJournalPort::intent(journal, id, action)
        })
    }
    fn completed(&self, id: &str, action: &RemovalActionRecord) -> Result<bool, String> {
        self.with_journal(Self::removal_scope(id), |journal| {
            RemovalJournalPort::completed(journal, id, action)
        })
    }
    fn record_intent(&mut self, id: &str, action: &RemovalActionRecord) -> Result<(), String> {
        self.with_journal(Self::removal_scope(id), |journal| {
            RemovalJournalPort::record_intent(journal, id, action)
        })
    }
    fn record_completed(&mut self, id: &str, action: &RemovalActionRecord) -> Result<(), String> {
        self.with_journal(Self::removal_scope(id), |journal| {
            RemovalJournalPort::record_completed(journal, id, action)
        })
    }
    fn record_intent_original(
        &mut self,
        id: &str,
        action: &RemovalActionRecord,
        original: serde_json::Value,
    ) -> Result<(), String> {
        self.with_journal(Self::removal_scope(id), |journal| {
            RemovalJournalPort::record_intent_original(journal, id, action, original)
        })
    }
    fn original(
        &self,
        id: &str,
        action: &RemovalActionRecord,
    ) -> Result<Option<serde_json::Value>, String> {
        self.with_journal(Self::removal_scope(id), |journal| {
            RemovalJournalPort::original(journal, id, action)
        })
    }
}

impl super::retire_exec::RetireJournalPort for FileReplacementJournal {
    fn intent(&self, step: &str) -> Result<bool, String> {
        self.with_retire(|j| j.intent(step))
    }
    fn completed(&self, step: &str) -> Result<bool, String> {
        self.with_retire(|j| j.completed(step))
    }
    fn record_intent(&mut self, step: &str) -> Result<(), String> {
        self.with_retire(|j| j.record_intent(step))
    }
    fn record_result(&mut self, step: &str, value: serde_json::Value) -> Result<(), String> {
        self.with_retire(|j| j.record_result(step, value))
    }
    fn result(&self, step: &str) -> Result<Option<serde_json::Value>, String> {
        self.with_retire(|j| j.result(step))
    }
}
impl FileReplacementJournal {
    fn with_retire<T>(
        &self,
        operation: impl FnOnce(
            &mut super::retire_exec::RetireReplacementJournal<'_>,
        ) -> Result<T, String>,
    ) -> Result<T, String> {
        let mut run = super::host::read_json(&self.path).map_err(|e| e.to_string())?;
        let mut persist = |run: &InstallerRunRecord| {
            super::host::atomic_json(&self.path, run).map_err(|e| e.to_string())
        };
        let mut journal =
            super::retire_exec::RetireReplacementJournal::new(&mut run, &mut persist)?;
        operation(&mut journal)
    }
}
