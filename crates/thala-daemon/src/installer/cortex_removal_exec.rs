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

/// 查詢清冊路徑下目前已追蹤的檔案數。
pub trait TrackedFilesPort {
    fn tracked_files(
        &self,
        repo: &std::path::Path,
        relative: &std::path::Path,
    ) -> Result<u64, String>;
}

/// 使用不取得選擇性鎖的 Git 查詢。
pub struct GitTrackedFilesPort;
impl TrackedFilesPort for GitTrackedFilesPort {
    fn tracked_files(
        &self,
        repo: &std::path::Path,
        relative: &std::path::Path,
    ) -> Result<u64, String> {
        use std::path::Component;
        if relative
            .components()
            .any(|part| !matches!(part, Component::Normal(_)))
            || relative.as_os_str().is_empty()
        {
            return Err("無效的 repo 相對路徑".into());
        }
        let output = std::process::Command::new("git")
            .arg("-C")
            .arg(repo)
            .args(["ls-files", "-z", "--"])
            .arg(relative)
            .env("GIT_OPTIONAL_LOCKS", "0")
            .env("GIT_LITERAL_PATHSPECS", "1")
            .output()
            .map_err(|e| e.to_string())?;
        if !output.status.success() {
            return Err("git ls-files 失敗".into());
        }
        Ok(output.stdout.iter().filter(|byte| **byte == 0).count() as u64)
    }
}

/// 逐項檢查連結本身；查詢錯誤不視為缺席。
pub fn verify_absent_items(paths: &[std::path::PathBuf]) -> Vec<Result<bool, String>> {
    paths
        .iter()
        .map(|path| {
            if !path.is_absolute() {
                return Err("路徑必須是絕對路徑".into());
            }
            let mut anchor = path.parent().ok_or("路徑缺少錨點")?;
            loop {
                if let Ok(root) = super::rooted::Root::open(anchor) {
                    let relative = path.strip_prefix(anchor).map_err(|e| e.to_string())?;
                    let relative = relative.to_str().ok_or("路徑不是 UTF-8")?;
                    return root
                        .observe(relative, false)
                        .map(|entry| entry.is_none())
                        .map_err(|e| e.to_string());
                }
                anchor = anchor.parent().ok_or("無法開啟錨點")?;
            }
        })
        .collect()
}

/// 驗證停用路徑屬於固定清冊，必須在任何變更前呼叫。
pub fn validate_disabled_paths(
    entries: &[super::cortex_inventory::ExecutableEntryView],
    home: &str,
    disabled: &[String],
) -> Result<(), String> {
    use super::cortex_inventory::EntryKind;
    use std::path::{Component, Path, PathBuf};
    let expand = |value: &str| -> Result<PathBuf, String> {
        let path = match value.strip_prefix("~/") {
            Some(rest) => Path::new(home).join(rest),
            None => PathBuf::from(value),
        };
        if !path.is_absolute()
            || path
                .components()
                .any(|part| !matches!(part, Component::RootDir | Component::Normal(_)))
            || value
                .split('/')
                .any(|part| part == "." || part == ".." || part.is_empty())
                && !value.starts_with('/')
        {
            return Err("停用路徑無效".into());
        }
        Ok(path)
    };
    for path in disabled {
        let path = expand(path)?;
        let mut covered = false;
        for item in entries {
            let entry = item.entry();
            let base = expand(&entry.path)?;
            if path == base || (entry.kind == EntryKind::Directory && path.starts_with(&base)) {
                covered = true;
                break;
            }
        }
        if !covered {
            return Err("停用路徑不在清冊內".into());
        }
    }
    Ok(())
}
