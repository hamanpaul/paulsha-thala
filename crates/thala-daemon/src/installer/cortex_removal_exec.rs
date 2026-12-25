//! 移除操作的意圖與完成紀錄。
use super::cortex_removal::RemovalActionRecord;
use std::collections::HashMap;

/// 每個操作的意圖必須先於其完成紀錄。
pub trait RemovalJournalPort {
    fn intent(&self, id: &str, action: &RemovalActionRecord) -> Result<bool, String>;
    fn completed(&self, id: &str, action: &RemovalActionRecord) -> Result<bool, String>;
    fn record_intent(&mut self, id: &str, action: &RemovalActionRecord) -> Result<(), String>;
    fn record_completed(&mut self, id: &str, action: &RemovalActionRecord) -> Result<(), String>;
    /// 記錄意圖並保存刪除前的目錄身分；已有意圖時保留第一次的值。
    fn record_intent_original(
        &mut self,
        id: &str,
        action: &RemovalActionRecord,
        original: serde_json::Value,
    ) -> Result<(), String>;
    /// 讀回意圖時保存的原始身分；舊版寫入的意圖沒有此值。
    fn original(
        &self,
        id: &str,
        action: &RemovalActionRecord,
    ) -> Result<Option<serde_json::Value>, String>;
}

/// 測試用記憶體 journal；恢復權限與刪除各有獨立紀錄。
#[derive(Default)]
pub struct MemoryRemovalJournalRecord {
    entries: HashMap<(String, bool), bool>,
    originals: HashMap<(String, bool), serde_json::Value>,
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
    fn record_intent_original(
        &mut self,
        id: &str,
        action: &RemovalActionRecord,
        original: serde_json::Value,
    ) -> Result<(), String> {
        if let std::collections::hash_map::Entry::Vacant(entry) =
            self.entries.entry(key(id, action))
        {
            entry.insert(false);
            self.originals.insert(key(id, action), original);
        }
        Ok(())
    }
    fn original(
        &self,
        id: &str,
        action: &RemovalActionRecord,
    ) -> Result<Option<serde_json::Value>, String> {
        Ok(self.originals.get(&key(id, action)).cloned())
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

/// 驗證停用路徑後，從固定清冊建立計畫並執行。
pub fn execute_inventory(
    entries: &[super::cortex_inventory::ExecutableEntryView],
    disabled: &[String],
    identities: &HashMap<String, super::cortex_removal::RemovalIdentityRecord>,
    journal: &mut dyn RemovalJournalPort,
    tracked: &dyn TrackedFilesPort,
    shutdown_confirmed: bool,
    home: &str,
) -> Result<(), String> {
    validate_disabled_paths(entries, home, disabled)?;
    let steps = super::cortex_removal::plan_removal(entries, home, disabled)?;
    execute_removal(
        &steps,
        identities,
        journal,
        tracked,
        shutdown_confirmed,
        home,
    )
}

/// 將路徑事實轉換成正式移除所用的觀察。
pub(in crate::installer) fn observe_removal(
    step: &super::cortex_removal::RemovalStepRecord,
    facts: Option<super::rooted::RootedEntryFacts>,
    tracked: &dyn TrackedFilesPort,
    home: &str,
) -> Result<super::cortex_removal::RemovalObservationRecord, String> {
    use super::cortex_inventory::{ContainerKind, EntryKind};
    use super::cortex_removal::RemovalObservationRecord;
    use super::rooted::RootedEntryKind;
    use std::path::Path;
    let mut observation = RemovalObservationRecord {
        exists: facts.is_some(),
        kind: None,
        device: None,
        inode: None,
        nlink: None,
        mode: None,
        symlink_target: None,
        children: None,
        tracked_files: None,
    };
    if let Some(facts) = facts {
        observation.kind = Some(match facts.kind {
            RootedEntryKind::File => EntryKind::File,
            RootedEntryKind::Directory
                if step.entry.kind == EntryKind::EmptyDirectory
                    && facts.children.as_ref().is_some_and(Vec::is_empty) =>
            {
                EntryKind::EmptyDirectory
            }
            RootedEntryKind::Directory => EntryKind::Directory,
            RootedEntryKind::Symlink => EntryKind::Symlink,
            RootedEntryKind::Socket => EntryKind::Socket,
            RootedEntryKind::Other => return Err("不支援的種類".into()),
        });
        observation.device = Some(facts.device);
        observation.inode = Some(facts.inode);
        observation.nlink = Some(facts.nlink);
        observation.mode = Some(facts.mode);
        observation.symlink_target = facts
            .symlink_target
            .map(|s| {
                s.into_string()
                    .map_err(|_| "symlink 目標不是 UTF-8".to_string())
            })
            .transpose()?;
        observation.children = facts
            .children
            .map(|v| {
                v.into_iter()
                    .map(|s| s.into_string().map_err(|_| "子項目不是 UTF-8".to_string()))
                    .collect::<Result<Vec<_>, _>>()
            })
            .transpose()?;
        if let Some(container) = &step.entry.container {
            if container.kind == ContainerKind::RepoUntracked {
                let repo = container.root.strip_prefix("~/").map_or_else(
                    || Path::new(&container.root).to_path_buf(),
                    |p| Path::new(home).join(p),
                );
                let relative = step.path.strip_prefix(&repo).map_err(|e| e.to_string())?;
                observation.tracked_files = Some(tracked.tracked_files(&repo, relative)?);
            }
        }
    }
    Ok(observation)
}

/// 開啟步驟的錨點（向上找到存在的祖先）並回傳相對路徑。
pub(in crate::installer) fn open_step(
    step: &super::cortex_removal::RemovalStepRecord,
) -> Result<(super::rooted::Root, String), String> {
    let mut anchor = step.anchor.as_path();
    let root = loop {
        match super::rooted::Root::open(anchor) {
            Ok(root) => break root,
            Err(error) => match anchor.parent() {
                Some(parent) => anchor = parent,
                None => return Err(error.to_string()),
            },
        }
    };
    let relative = step
        .path
        .strip_prefix(anchor)
        .map_err(|e| e.to_string())?
        .to_str()
        .ok_or("路徑不是 UTF-8")?
        .to_owned();
    Ok((root, relative))
}

/// 依固定清冊順序執行，任一操作失敗即停止。
pub(in crate::installer) fn execute_removal(
    steps: &[super::cortex_removal::RemovalStepRecord],
    identities: &HashMap<String, super::cortex_removal::RemovalIdentityRecord>,
    journal: &mut dyn RemovalJournalPort,
    tracked: &dyn TrackedFilesPort,
    shutdown_confirmed: bool,
    home: &str,
) -> Result<(), String> {
    use super::cortex_inventory::EntryKind;
    use super::cortex_removal::{judge_removal, RemovalJudgmentRecord};
    use super::rooted::{RootedEntryKind, SymlinkIdentity};
    use std::path::Path;
    for step in steps {
        let (root, relative) = open_step(step)?;
        let relative = relative.as_str();
        let intent = journal.intent(&step.id, &step.action)?;
        let completed = journal.completed(&step.id, &step.action)?;
        let facts = root
            .observe(relative, matches!(step.action, RemovalActionRecord::Remove))
            .map_err(|e| e.to_string())?;
        let expected = identities.get(&step.id);
        if let RemovalActionRecord::RestoreMode { mode } = step.action {
            if completed {
                continue;
            }
            let facts = facts.ok_or("恢復權限項目不存在")?;
            let expected = expected.ok_or("缺少預期身分")?;
            let kind_matches = matches!(
                (step.entry.kind, facts.kind),
                (EntryKind::File, RootedEntryKind::File)
                    | (
                        EntryKind::Directory | EntryKind::EmptyDirectory,
                        RootedEntryKind::Directory
                    )
            );
            if !kind_matches || facts.device != expected.device || facts.inode != expected.inode {
                return Err("種類或身分改變".into());
            }
            let (device, inode, _) = root.mode(relative).map_err(|e| e.to_string())?;
            if device != expected.device || inode != expected.inode {
                return Err("種類或身分改變".into());
            }
            journal.record_intent(&step.id, &step.action)?;
            root.set_mode(relative, expected.device, expected.inode, mode)
                .map_err(|e| e.to_string())?;
            journal.record_completed(&step.id, &step.action)?;
            continue;
        }
        let observation = observe_removal(step, facts, tracked, home)?;
        match judge_removal(
            &step.entry,
            expected,
            &observation,
            intent,
            completed,
            shutdown_confirmed,
            home,
        )? {
            RemovalJudgmentRecord::Stop(reason) => return Err(reason),
            RemovalJudgmentRecord::Completed => {
                if !completed {
                    if !intent {
                        journal.record_intent(&step.id, &step.action)?;
                    }
                    journal.record_completed(&step.id, &step.action)?;
                }
                continue;
            }
            RemovalJudgmentRecord::Continue => (),
        }
        let expected = expected.ok_or("缺少預期身分")?;
        journal.record_intent(&step.id, &step.action)?;
        let result = match step.entry.kind {
            EntryKind::File => root.unlink_file(
                relative,
                expected.device,
                observation.inode.ok_or("缺少 inode")?,
            ),
            EntryKind::EmptyDirectory => {
                root.rmdir_empty(relative, expected.device, expected.inode)
            }
            EntryKind::Socket => root.unlink_socket(relative, expected.device, expected.inode),
            EntryKind::Symlink => root.unlink_symlink(
                relative,
                SymlinkIdentity {
                    device: expected.device,
                    inode: expected.inode,
                },
                std::ffi::OsStr::new(
                    observation
                        .symlink_target
                        .as_deref()
                        .ok_or("缺少 symlink 目標")?,
                ),
            ),
            EntryKind::Directory => {
                let children = step
                    .entry
                    .children
                    .iter()
                    .filter_map(|child| {
                        Path::new(child)
                            .strip_prefix(&step.entry.path)
                            .ok()?
                            .components()
                            .next()?
                            .as_os_str()
                            .to_str()
                            .map(str::to_owned)
                    })
                    .collect::<Vec<_>>();
                root.remove_inventory_dir(relative, expected.device, expected.inode, &children)
            }
            _ => return Err("此種類不能刪除".into()),
        };
        result.map_err(|e| e.to_string())?;
        journal.record_completed(&step.id, &step.action)?;
    }
    Ok(())
}
