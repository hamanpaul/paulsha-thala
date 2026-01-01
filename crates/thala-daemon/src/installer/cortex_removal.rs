//! cortex 移除計畫；不執行檔案操作。
use super::cortex_inventory::{EntryKind, ExecutableEntryView, InventoryEntryRecord};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// 清冊項目識別：項目正規化 JSON 的 sha256。
// 以 #[path] 納入 cortex.rs 的外部測試 crate 看不到 pub(in crate::installer)，
// 故用 pub 並隱藏於文件；僅供 installer 內部共用。
#[doc(hidden)]
pub fn removal_item_id(entry: &InventoryEntryRecord) -> Result<String, String> {
    let canonical = serde_json::to_vec(&serde_json::to_value(entry).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    Ok(format!("{:x}", Sha256::digest(canonical)))
}

/// 停用副本在第 10 步恢復的權限；此種類不能恢復權限時回 None。
#[doc(hidden)]
pub fn restore_mode_for(kind: EntryKind) -> Option<u32> {
    match kind {
        EntryKind::Directory | EntryKind::EmptyDirectory => Some(0o700),
        EntryKind::File => Some(0o600),
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemovalStepRecord {
    pub id: String,
    pub path: PathBuf,
    pub anchor: PathBuf,
    pub entry: InventoryEntryRecord,
    pub action: RemovalActionRecord,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemovalActionRecord {
    RestoreMode { mode: u32 },
    Remove,
}

/// 從已驗證清冊建立刪除順序；停用紀錄以清冊原始路徑表示。
pub fn plan_removal(
    entries: &[ExecutableEntryView],
    home: &str,
    disabled: &[String],
) -> Result<Vec<RemovalStepRecord>, String> {
    fn expand(path: &str, home: &str) -> PathBuf {
        match path.strip_prefix("~/") {
            Some(rest) => Path::new(home).join(rest),
            None => PathBuf::from(path),
        }
    }
    if !Path::new(home).is_absolute() {
        return Err("HOME 必須是絕對路徑".into());
    }
    if entries
        .iter()
        .any(|item| matches!(item.entry().kind, EntryKind::GitRef | EntryKind::Worktree))
    {
        return Err("Git ref 與 worktree 必須由 git 操作處理".into());
    }
    let paths: HashSet<_> = entries
        .iter()
        .map(|item| expand(&item.entry().path, home))
        .collect();
    if paths.len() != entries.len() {
        return Err("清冊路徑重複".into());
    }
    let mut plan = Vec::new();
    for item in entries {
        let entry = item.entry();
        let path = expand(&entry.path, home);
        let mut anchor = path.parent().ok_or("路徑缺少祖先")?;
        while paths.contains(anchor) {
            anchor = anchor.parent().ok_or("路徑缺少錨點")?;
        }
        let anchor = anchor.to_path_buf();
        let id = removal_item_id(entry)?;
        let restore_mode = if disabled.contains(&entry.path) {
            Some(restore_mode_for(entry.kind).ok_or("此種類不能恢復權限")?)
        } else {
            None
        };
        plan.push(RemovalStepRecord {
            id,
            path,
            anchor,
            entry: entry.clone(),
            action: match restore_mode {
                Some(mode) => RemovalActionRecord::RestoreMode { mode },
                None => RemovalActionRecord::Remove,
            },
        });
    }
    fn rank(kind: EntryKind) -> u8 {
        match kind {
            EntryKind::Symlink => 0,
            EntryKind::Socket => 1,
            EntryKind::File => 2,
            EntryKind::EmptyDirectory => 3,
            EntryKind::Directory => 4,
            _ => 5,
        }
    }
    plan.sort_by(|a, b| {
        b.path
            .components()
            .count()
            .cmp(&a.path.components().count())
            .then_with(|| rank(a.entry.kind).cmp(&rank(b.entry.kind)))
            .then_with(|| a.path.cmp(&b.path))
    });
    let mut steps: Vec<_> = plan
        .iter()
        .filter(|step| {
            matches!(step.action, RemovalActionRecord::RestoreMode { .. })
                && matches!(
                    step.entry.kind,
                    EntryKind::Directory | EntryKind::EmptyDirectory
                )
        })
        .cloned()
        .collect();
    steps.sort_by(|a, b| {
        a.path
            .components()
            .count()
            .cmp(&b.path.components().count())
            .then_with(|| a.path.cmp(&b.path))
    });
    for mut step in plan {
        if matches!(step.action, RemovalActionRecord::RestoreMode { .. }) {
            if step.entry.kind == EntryKind::File {
                steps.push(step.clone());
            }
            step.action = RemovalActionRecord::Remove;
        }
        steps.push(step);
    }
    Ok(steps)
}

/// 盤點時取得的型別化身分，不解析清冊中的自由文字。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemovalIdentityRecord {
    pub device: u64,
    pub inode: u64,
}

/// 觀察到的事實；缺少必要事實時不得推論為安全。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemovalObservationRecord {
    pub exists: bool,
    pub kind: Option<EntryKind>,
    pub device: Option<u64>,
    pub inode: Option<u64>,
    pub nlink: Option<u64>,
    pub mode: Option<u32>,
    pub symlink_target: Option<String>,
    pub children: Option<Vec<String>>,
    pub tracked_files: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemovalJudgmentRecord {
    Continue,
    Completed,
    Stop(String),
}

/// 判定下一步；身分由呼叫者提供與清冊綁定的盤點事實。
pub fn judge_removal(
    entry: &InventoryEntryRecord,
    expected: Option<&RemovalIdentityRecord>,
    observation: &RemovalObservationRecord,
    intent: bool,
    completed: bool,
    shutdown_confirmed: bool,
    home: &str,
) -> Result<RemovalJudgmentRecord, String> {
    if !observation.exists {
        return Ok(
            if completed || intent || (entry.vanishes_on_stop && shutdown_confirmed) {
                RemovalJudgmentRecord::Completed
            } else {
                RemovalJudgmentRecord::Stop("項目意外消失".into())
            },
        );
    }
    if completed {
        return Ok(RemovalJudgmentRecord::Stop("已完成項目重新出現".into()));
    }
    let kind = observation.kind.ok_or("缺少種類")?;
    let expected = expected.ok_or("缺少預期身分")?;
    let device = observation.device.ok_or("缺少 device")?;
    let inode = observation.inode.ok_or("缺少 inode")?;
    observation.mode.ok_or("缺少 mode")?;
    if kind != entry.kind
        || device != expected.device
        || (inode != expected.inode && !(entry.rewritten_until_stop && shutdown_confirmed))
    {
        return Ok(RemovalJudgmentRecord::Stop("種類或身分改變".into()));
    }
    if kind == EntryKind::File && observation.nlink.ok_or("缺少 nlink")? != 1 {
        return Ok(RemovalJudgmentRecord::Stop("檔案連結數不符".into()));
    }
    if kind == EntryKind::Symlink {
        let actual = observation
            .symlink_target
            .as_ref()
            .ok_or("缺少 symlink 目標")?;
        let target = &entry
            .symlink
            .as_ref()
            .ok_or("缺少清冊 symlink 目標")?
            .target;
        let expand = |s: &str| match s.strip_prefix("~/") {
            Some(rest) => format!("{}/{}", home.trim_end_matches('/'), rest),
            None => s.to_owned(),
        };
        if expand(actual) != expand(target) {
            return Ok(RemovalJudgmentRecord::Stop("symlink 目標改變".into()));
        }
    }
    if matches!(kind, EntryKind::Directory | EntryKind::EmptyDirectory) {
        let children = observation.children.as_ref().ok_or("缺少目錄子項目")?;
        let allowed: HashSet<_> = entry
            .children
            .iter()
            .filter_map(|child| {
                Path::new(child)
                    .strip_prefix(&entry.path)
                    .ok()
                    .and_then(|relative| relative.components().next())
                    .map(|component| component.as_os_str())
            })
            .collect();
        if children.iter().any(|child| {
            kind == EntryKind::EmptyDirectory || !allowed.contains(std::ffi::OsStr::new(child))
        }) {
            return Ok(RemovalJudgmentRecord::Stop("目錄有清冊外子項目".into()));
        }
    }
    if entry
        .container
        .as_ref()
        .is_some_and(|c| c.kind == super::cortex_inventory::ContainerKind::RepoUntracked)
        && observation.tracked_files.ok_or("缺少已追蹤檔數")? != 0
    {
        return Ok(RemovalJudgmentRecord::Stop("含有已追蹤檔案".into()));
    }
    Ok(RemovalJudgmentRecord::Continue)
}
