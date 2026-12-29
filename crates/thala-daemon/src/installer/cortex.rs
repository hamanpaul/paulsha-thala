//! Cortex 交接設定與停用介面。
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use super::cortex_disable::{DisableEntryKind, DisableInventoryRecord};
use super::cortex_disable_exec::{
    execute_disable, restore, verify_disabled, DisableJournalPort, HostOpsPort,
};
use super::cortex_git::GitRecord;
use super::cortex_git_exec::{execute_git, verify_git_absent, GitPort};
use super::cortex_inventory::{EntryKind, InventoryDocumentRecord};
use super::cortex_removal::{
    removal_item_id, restore_mode_for, RemovalActionRecord, RemovalIdentityRecord,
};
use super::cortex_removal_exec::{
    execute_inventory, validate_disabled_paths, verify_absent_items, RemovalJournalPort,
    TrackedFilesPort,
};
use super::cortex_writers::{
    detect_process_writers, detect_systemd_writers, scan_legacy_roots, CortexAuthorityRef,
    WriterProbePort,
};
use super::{InstallerError, LegacyAdapterPort};
use thala_domain::replacement_fence::LegacyScanRecord;

// 整合測試也會直接載入此模組，並沿用正式函式庫的 WriterProbePort。
#[cfg(test)]
thread_local! {
    pub(super) static SHUTDOWN_CLOCK: std::cell::Cell<Option<Instant>> = const { std::cell::Cell::new(None) };
}

/// 交接時凍結的清冊與探測設定。
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CortexAdapterConfigRecord {
    pub home: PathBuf,
    pub disable_inventory: DisableInventoryRecord,
    pub probes: HashMap<String, (String, String)>,
    pub authority_roots: Vec<CortexAuthorityRef>,
    pub absent_roots: Vec<PathBuf>,
    pub inventory: InventoryDocumentRecord,
    pub identities: HashMap<String, RemovalIdentityRecord>,
    pub git: GitRecord,
    pub restart_period_secs: u64,
}

/// 正式替換使用的凍結設定。
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CortexInstallConfigRecord {
    pub instance: String,
    pub(crate) retire: super::retire_ports::RetireConfigRecord,
    pub readback_samples: usize,
    pub systemctl: PathBuf,
    pub copy_roots: Vec<PathBuf>,
    pub adapter: CortexAdapterConfigRecord,
    /// 安裝後驗證的預期值；凍結檔的 sha256 即 owner 簽核的清單，故預期值放在這裡。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub post_install: Option<PostInstallExpectationRecord>,
}

/// 安裝後驗證的預期值（只來自凍結設定，不硬編碼門檻）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PostInstallExpectationRecord {
    pub target_branch: String,
    pub integration_gate_revision: u32,
    pub gate_timeout_secs: u64,
    pub agent_parallelism: u32,
}

impl PostInstallExpectationRecord {
    /// 一次列出全部不合規則之處。
    pub fn validate(&self) -> Result<(), Vec<String>> {
        let mut errors = Vec::new();
        let branch = self.target_branch.trim();
        if branch.is_empty() {
            errors.push("post_install.target_branch 不可空白".to_owned());
        } else if self.target_branch.starts_with('-') {
            errors.push("post_install.target_branch 不可以 - 開頭".to_owned());
        }
        if self.integration_gate_revision == 0 {
            errors.push("post_install.integration_gate_revision 必須大於 0".to_owned());
        }
        if self.gate_timeout_secs == 0 {
            errors.push("post_install.gate_timeout_secs 必須大於 0".to_owned());
        }
        if self.agent_parallelism == 0 {
            errors.push("post_install.agent_parallelism 必須大於 0".to_owned());
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors)
        }
    }
}

impl CortexAdapterConfigRecord {
    /// gb10 兩個 venv 的副本匯入探測，清冊須先列套件目錄再列 console。
    pub fn gb10_probes() -> HashMap<String, (String, String)> {
        let mut probes = HashMap::new();
        for root in [
            "~/projects/paulshaclaw/.venv",
            "~/.local/share/pipx/venvs/paulsha-cortex",
        ] {
            let python = format!("{root}/bin/python");
            for (suffix, module) in [
                (
                    "lib/python3.12/site-packages/paulsha_cortex",
                    "paulsha_cortex.control.client",
                ),
                ("bin/cortex", "paulsha_cortex.cli"),
            ] {
                probes.insert(format!("{root}/{suffix}"), (python.clone(), module.into()));
            }
        }
        probes
    }
}

/// 停用作業的可替換介面；還原後重新停用須由呼叫端建立新 journal 範圍。
#[allow(dead_code)] // D1-6 接線前僅供測試建構。
pub(crate) struct CortexLegacy<H, W, J, G, T, R> {
    pub config: CortexAdapterConfigRecord,
    pub host: RefCell<H>,
    pub writer: W,
    pub journal: RefCell<J>,
    pub git: G,
    pub tracked: T,
    pub removal_journal: RefCell<R>,
}

fn expand_home(path: &str, home: &std::path::Path) -> PathBuf {
    path.strip_prefix("~/")
        .map_or_else(|| PathBuf::from(path), |relative| home.join(relative))
}

impl<
        H: HostOpsPort,
        W: WriterProbePort,
        J: DisableJournalPort,
        G: GitPort,
        T: TrackedFilesPort,
        R: RemovalJournalPort,
    > CortexLegacy<H, W, J, G, T, R>
{
    /// 第 10 步已開始：刪除 journal 對清冊任一項目已有 Remove 或 RestoreMode 意圖。
    fn removal_started(&self) -> Result<bool, InstallerError> {
        let journal = self.removal_journal.borrow();
        for entry in &self.config.inventory.entries {
            let id = removal_item_id(entry).map_err(InstallerError::Adapter)?;
            let mut actions = vec![RemovalActionRecord::Remove];
            actions.extend(
                restore_mode_for(entry.kind).map(|mode| RemovalActionRecord::RestoreMode { mode }),
            );
            for action in &actions {
                if journal
                    .intent(&id, action)
                    .map_err(InstallerError::Adapter)?
                {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    /// 副本仍受控：在清冊內、身分與凍結紀錄相符，且權限為 000，
    /// 或刪除 journal 有該副本的 RestoreMode 意圖且權限正好等於恢復值。其餘一律為否。
    fn copy_still_controlled(&self, path: &str) -> Result<bool, InstallerError> {
        let Some(entry) = self
            .config
            .inventory
            .entries
            .iter()
            .find(|entry| entry.path == path)
        else {
            return Ok(false);
        };
        let id = removal_item_id(entry).map_err(InstallerError::Adapter)?;
        let Some(expected) = self.config.identities.get(&id) else {
            return Ok(false);
        };
        let copy = self
            .host
            .borrow_mut()
            .copy(path)
            .map_err(InstallerError::Adapter)?;
        if copy.device != expected.device || copy.inode != expected.inode {
            return Ok(false);
        }
        let mode = copy.mode & 0o7777;
        if mode == 0 {
            return Ok(true);
        }
        let Some(restore) = restore_mode_for(entry.kind) else {
            return Ok(false);
        };
        Ok(mode == restore
            && self
                .removal_journal
                .borrow()
                .intent(&id, &RemovalActionRecord::RestoreMode { mode: restore })
                .map_err(InstallerError::Adapter)?)
    }
}

pub(in crate::installer) fn writers_can_restart(
    disable_inventory: &DisableInventoryRecord,
    home: &std::path::Path,
    host: &mut impl HostOpsPort,
) -> Result<Vec<(String, bool)>, InstallerError> {
    let mut result = Vec::new();
    for entry in &disable_inventory.entries {
        let value = match &entry.kind {
            DisableEntryKind::UserTimer { unit, wants, .. } => {
                let f = host
                    .unit(unit, Some(wants))
                    .map_err(InstallerError::Adapter)?
                    .facts;
                let wants_exists = f
                    .wants_exists
                    .ok_or_else(|| InstallerError::Adapter("缺少 wants 狀態".into()))?;
                !matches!(f.unit_file_state.as_str(), "disabled" | "not-found")
                    || wants_exists
                    || f.active_state != "inactive"
            }
            DisableEntryKind::UserService { unit, wants } => {
                let f = host
                    .unit(unit, wants.as_deref())
                    .map_err(InstallerError::Adapter)?
                    .facts;
                let wants_exists = if wants.is_some() {
                    f.wants_exists
                        .ok_or_else(|| InstallerError::Adapter("缺少 wants 狀態".into()))?
                } else {
                    false
                };
                !matches!(f.unit_file_state.as_str(), "disabled" | "not-found") || wants_exists
            }
            DisableEntryKind::ProgramCopy { path, .. } => {
                let expanded = path.strip_prefix("~/").map_or_else(
                    || std::path::PathBuf::from(path),
                    |relative| home.join(relative),
                );
                let absent = verify_absent_items(&[expanded])
                    .remove(0)
                    .map_err(InstallerError::Adapter)?;
                !absent && host.copy(path).map_err(InstallerError::Adapter)?.mode & 0o7777 != 0
            }
        };
        result.push((entry.id.clone(), value));
    }
    for process in host.processes().map_err(InstallerError::Adapter)? {
        let old = process.started_unix < disable_inventory.migrated_since_unix
            && disable_inventory
                .legacy_command_fragments
                .iter()
                .any(|fragment| process.command_line.contains(fragment));
        if old
            || process
                .command_line
                .contains(&disable_inventory.cortex_command_marker)
        {
            result.push((format!("pid:{}", process.pid), true));
        }
    }
    Ok(result)
}

impl<
        H: HostOpsPort,
        W: WriterProbePort,
        J: DisableJournalPort,
        G: GitPort,
        T: TrackedFilesPort,
        R: RemovalJournalPort,
    > LegacyAdapterPort for CortexLegacy<H, W, J, G, T, R>
{
    fn disable_entrypoints(&self) -> Result<(), InstallerError> {
        execute_disable(
            &self.config.disable_inventory,
            &mut *self.host.borrow_mut(),
            &mut *self.journal.borrow_mut(),
            &self.config.probes,
        )
        .map_err(InstallerError::Adapter)
    }
    fn probe_surfaces(&self) -> Result<Vec<(String, bool)>, InstallerError> {
        let inventory = &self.config.disable_inventory;
        super::cortex_disable::validate_disable_inventory(inventory)
            .map_err(|e| InstallerError::Adapter(format!("{e:?}")))?;
        let mut remaining = inventory.clone();
        let started = self.removal_started()?;
        // Some(結果) 表示不交給匯入探測：副本已不存在，或第 10 步已開始而只核對受控狀態。
        let mut settled: Vec<Option<bool>> = Vec::with_capacity(inventory.entries.len());
        for entry in &inventory.entries {
            let value = if let DisableEntryKind::ProgramCopy { path, .. } = &entry.kind {
                let expanded = expand_home(path, &self.config.home);
                if verify_absent_items(&[expanded])
                    .remove(0)
                    .map_err(InstallerError::Adapter)?
                {
                    Some(true)
                } else if started {
                    Some(self.copy_still_controlled(path)?)
                } else {
                    None
                }
            } else {
                None
            };
            settled.push(value);
        }
        remaining.entries = inventory
            .entries
            .iter()
            .zip(&settled)
            .filter(|(_, value)| value.is_none())
            .map(|(entry, _)| entry.clone())
            .collect();
        let evaluation = verify_disabled(
            &remaining,
            &mut *self.host.borrow_mut(),
            &self.config.probes,
        )
        .map_err(InstallerError::Adapter)?;
        if !evaluation.blockers.is_empty() || !evaluation.stop_processes.is_empty() {
            return Err(InstallerError::Adapter("停用仍有阻礙或程序".into()));
        }
        let mut evaluated = evaluation.entries.into_iter();
        Ok(inventory
            .entries
            .iter()
            .zip(settled)
            .map(|(entry, value)| match value {
                Some(disabled) => (entry.id.clone(), disabled),
                None => evaluated.next().expect("清冊驗證結果缺少項目"),
            })
            .collect())
    }
    fn stop_and_disable(&self) -> Result<(), InstallerError> {
        self.disable_entrypoints()?;
        if self.probe_surfaces()?.iter().any(|(_, disabled)| !disabled) {
            return Err(InstallerError::Adapter("入口尚未停用".into()));
        }
        Ok(())
    }
    fn shutdown_acknowledged(&self, timeout_secs: u64) -> Result<bool, InstallerError> {
        let now = Instant::now;
        #[cfg(test)]
        let now = || SHUTDOWN_CLOCK.get().unwrap_or_else(now);
        let deadline = now()
            .checked_add(Duration::from_secs(timeout_secs))
            .ok_or_else(|| InstallerError::Adapter("期限溢位".into()))?;
        loop {
            // 同步探測若本身卡住，無法在此強制中斷。
            if now() >= deadline {
                return Ok(false);
            }
            let processes = detect_process_writers(&self.writer)
                .map_err(|e| InstallerError::Adapter(format!("{e:?}")))?;
            if now() >= deadline {
                return Ok(false);
            }
            let units = detect_systemd_writers(&self.writer)
                .map_err(|e| InstallerError::Adapter(format!("{e:?}")))?;
            if now() >= deadline {
                return Ok(false);
            }
            if processes.is_empty() && units.is_empty() {
                return Ok(true);
            }
            let remaining = deadline.saturating_duration_since(now());
            if remaining.is_zero() {
                return Ok(false);
            }
            let wait = remaining.min(Duration::from_millis(100));
            #[cfg(test)]
            if let Some(time) = SHUTDOWN_CLOCK.get() {
                SHUTDOWN_CLOCK.set(Some(time + wait));
                continue;
            }
            std::thread::sleep(wait);
        }
    }
    fn authority_scan(&self) -> Result<LegacyScanRecord, InstallerError> {
        for (path, absent) in
            self.config
                .absent_roots
                .iter()
                .zip(super::cortex_removal_exec::verify_absent_items(
                    &self.config.absent_roots,
                ))
        {
            if !absent.map_err(InstallerError::Adapter)? {
                return Err(InstallerError::Adapter(format!(
                    "預期不存在的根已出現: {}",
                    path.display()
                )));
            }
        }
        scan_legacy_roots(&self.writer, &self.config.authority_roots)
            .map_err(|e| InstallerError::Adapter(format!("{e:?}")))
    }
    fn writers_can_restart(&self) -> Result<Vec<(String, bool)>, InstallerError> {
        let mut result = writers_can_restart(
            &self.config.disable_inventory,
            &self.config.home,
            &mut *self.host.borrow_mut(),
        )?;
        // 自由函式依清冊順序回傳每個項目一筆；程序項目附在其後。
        for (entry, (_, restartable)) in self
            .config
            .disable_inventory
            .entries
            .iter()
            .zip(&mut result)
        {
            if let DisableEntryKind::ProgramCopy { path, .. } = &entry.kind {
                if *restartable && self.copy_still_controlled(path)? {
                    *restartable = false;
                }
            }
        }
        Ok(result)
    }
    fn remove_all(&self) -> Result<(), InstallerError> {
        if self
            .writers_can_restart()?
            .iter()
            .any(|(_, active)| *active)
            || !self.shutdown_acknowledged(30)?
        {
            return Err(InstallerError::Adapter("writer 尚未停用".into()));
        }
        let inventory = super::cortex_inventory::build_executable(&self.config.inventory)
            .map_err(|e| InstallerError::Adapter(format!("{e:?}")))?;
        let disable_journal = self.journal.borrow();
        let mut named = std::collections::HashSet::new();
        let mut removed = std::collections::HashSet::new();
        for entry in &self.config.disable_inventory.entries {
            let wants = match &entry.kind {
                DisableEntryKind::UserTimer { wants, .. } => Some(wants),
                DisableEntryKind::UserService { wants, .. } => wants.as_ref(),
                _ => None,
            };
            let Some(wants) = wants else { continue };
            named.insert(wants);
            if disable_journal
                .completed(&entry.id, "disable")
                .map_err(InstallerError::Adapter)?
            {
                removed.insert(wants);
            }
        }
        for item in &inventory.entries {
            let entry = item.entry();
            if removed.contains(&entry.path) && entry.kind != EntryKind::Symlink {
                return Err(InstallerError::Adapter("停用連結種類不是 symlink".into()));
            }
        }
        let mut clones = std::collections::HashSet::new();
        let mut entries = Vec::new();
        for item in inventory.entries {
            let entry = item.entry();
            if let Some(id) = &entry.git_item {
                let path = entry
                    .path
                    .strip_prefix("~/")
                    .map_or_else(|| PathBuf::from(&entry.path), |p| self.config.home.join(p));
                let matches = match entry.kind {
                    EntryKind::Directory => {
                        clones.insert(id.clone())
                            && self
                                .config
                                .git
                                .clones
                                .iter()
                                .any(|c| c.id == *id && std::path::Path::new(&c.path) == path)
                    }
                    EntryKind::GitRef => self
                        .config
                        .git
                        .refs
                        .iter()
                        .any(|r| r.id == *id && r.ref_name == entry.path),
                    EntryKind::Worktree => self
                        .config
                        .git
                        .worktrees
                        .iter()
                        .any(|w| w.id == *id && std::path::Path::new(&w.path) == path),
                    _ => false,
                };
                if !matches {
                    return Err(InstallerError::Adapter("Git 清冊不一致".into()));
                }
            } else {
                entries.push(item);
            }
        }
        if clones.len() != self.config.git.clones.len() {
            return Err(InstallerError::Adapter("Git clone 清冊不一致".into()));
        }
        let disabled: Vec<_> = self
            .config
            .disable_inventory
            .entries
            .iter()
            .filter_map(|e| match &e.kind {
                DisableEntryKind::ProgramCopy { path, .. } => Some(path.clone()),
                _ => None,
            })
            .collect();
        let home = self
            .config
            .home
            .to_str()
            .ok_or_else(|| InstallerError::Adapter("HOME 不是 UTF-8".into()))?;
        validate_disabled_paths(&entries, home, &disabled).map_err(InstallerError::Adapter)?;
        let steps = super::cortex_removal::plan_removal(&entries, home, &disabled)
            .map_err(InstallerError::Adapter)?;
        if steps
            .iter()
            .any(|s| !self.config.identities.contains_key(&s.id))
        {
            return Err(InstallerError::Adapter("缺少預期身分".into()));
        }
        let mut journal = self.removal_journal.borrow_mut();
        for step in steps.iter().filter(|step| {
            named.contains(&step.entry.path)
                && matches!(
                    step.action,
                    super::cortex_removal::RemovalActionRecord::Remove
                )
        }) {
            let completed = removed.contains(&step.entry.path);
            let action = &step.action;
            let absent = verify_absent_items(std::slice::from_ref(&step.path))
                .into_iter()
                .next()
                .expect("單一路徑必有觀察結果")
                .map_err(InstallerError::Adapter)?;
            if completed {
                if !absent {
                    return Err(InstallerError::Adapter("停用已移除的連結重新出現".into()));
                }
                if !journal
                    .completed(&step.id, action)
                    .map_err(InstallerError::Adapter)?
                {
                    journal
                        .record_intent(&step.id, action)
                        .map_err(InstallerError::Adapter)?;
                    journal
                        .record_completed(&step.id, action)
                        .map_err(InstallerError::Adapter)?;
                }
            } else if absent
                && !journal
                    .intent(&step.id, action)
                    .map_err(InstallerError::Adapter)?
                && !journal
                    .completed(&step.id, action)
                    .map_err(InstallerError::Adapter)?
            {
                return Err(InstallerError::Adapter("項目意外消失".into()));
            }
        }
        execute_git(
            &self.git,
            &self.config.git,
            &self.config.inventory.protected_paths,
            &mut *journal,
        )
        .map_err(InstallerError::Adapter)?;
        execute_inventory(
            &entries,
            &disabled,
            &self.config.identities,
            &mut *journal,
            &self.tracked,
            true,
            home,
        )
        .map_err(InstallerError::Adapter)
    }
    fn verify_absent(&self) -> Result<bool, InstallerError> {
        let inventory = super::cortex_inventory::build_executable(&self.config.inventory)
            .map_err(|e| InstallerError::Adapter(format!("{e:?}")))?;
        for item in &inventory.entries {
            let entry = item.entry();
            if matches!(entry.kind, EntryKind::GitRef)
                && !entry.git_item.as_ref().is_some_and(|id| {
                    self.config
                        .git
                        .refs
                        .iter()
                        .any(|r| r.id == *id && r.ref_name == entry.path)
                })
            {
                return Err(InstallerError::Adapter("Git 清冊不一致".into()));
            }
        }
        let paths: Vec<_> = inventory
            .entries
            .iter()
            .filter(|item| !matches!(item.entry().kind, EntryKind::GitRef))
            .map(|item| {
                let path = &item.entry().path;
                path.strip_prefix("~/")
                    .map_or_else(|| PathBuf::from(path), |p| self.config.home.join(p))
            })
            .collect();
        let git = verify_git_absent(&self.git, &self.config.git);
        let mut absent = true;
        for result in verify_absent_items(&paths)
            .into_iter()
            .chain(git.refs)
            .chain(git.worktrees)
            .chain(git.clones)
        {
            absent &= result.map_err(InstallerError::Adapter)?;
        }
        for (_, can_restart) in self.writers_can_restart()? {
            absent &= !can_restart;
        }
        Ok(absent)
    }
    fn reenable_entrypoints(&self) -> Result<(), InstallerError> {
        restore(
            &self.config.disable_inventory,
            &mut *self.host.borrow_mut(),
            &mut *self.journal.borrow_mut(),
        )
        .map_err(InstallerError::Adapter)
    }
    fn restart_period_secs(&self) -> u64 {
        self.config.restart_period_secs
    }
}
