//! cortex 停用操作的意圖與結果記錄。
use std::collections::HashMap;

/// 操作前觀察到的原狀。
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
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

pub(in crate::installer) fn observe_disabled(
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

#[cfg(target_os = "linux")]
pub(super) fn parse_process_stat(stat: &str) -> Result<(char, u64), String> {
    let tail = stat.rsplit_once(')').ok_or("程序 stat 格式錯誤")?.1;
    let mut fields = tail.split_whitespace();
    let state = fields
        .next()
        .and_then(|s| s.chars().next())
        .ok_or("缺少程序狀態")?;
    // 狀態是第 3 欄，跳過第 4 至 21 欄後讀取啟動時間。
    let ticks = fields
        .nth(18)
        .ok_or("缺少程序啟動時間")?
        .parse()
        .map_err(|_| "程序啟動時間錯誤")?;
    Ok((state, ticks))
}

#[cfg(target_os = "linux")]
pub(super) fn parse_boot_time(stat: &str) -> Result<i64, String> {
    let mut lines = stat.lines().filter_map(|line| line.strip_prefix("btime "));
    let value = lines
        .next()
        .ok_or("缺少開機時間")?
        .trim()
        .parse()
        .map_err(|_| "開機時間錯誤")?;
    if lines.next().is_some() {
        return Err("重複開機時間".into());
    }
    Ok(value)
}

#[cfg(target_os = "linux")]
pub(super) fn unix_start_time(boot: i64, ticks: u64, frequency: u64) -> Result<i64, String> {
    let seconds = ticks
        .checked_div(frequency)
        .and_then(|v| i64::try_from(v).ok())
        .ok_or("時鐘頻率錯誤")?;
    boot.checked_add(seconds)
        .ok_or_else(|| "啟動時間溢位".into())
}

/// Linux 主機操作；只允許在指定根目錄內調整副本權限。
#[cfg(target_os = "linux")]
pub struct SystemHostOpsPort {
    systemctl: std::path::PathBuf,
    home: std::path::PathBuf,
    roots: Vec<std::path::PathBuf>,
    observed: HashMap<(u32, u64), u32>,
}

#[cfg(target_os = "linux")]
impl SystemHostOpsPort {
    pub fn new(
        systemctl: impl Into<std::path::PathBuf>,
        home: impl Into<std::path::PathBuf>,
        roots: Vec<std::path::PathBuf>,
    ) -> Self {
        Self {
            systemctl: systemctl.into(),
            home: home.into(),
            roots,
            observed: HashMap::new(),
        }
    }
    fn expand(&self, path: &str) -> std::path::PathBuf {
        path.strip_prefix("~/")
            .map_or_else(|| path.into(), |p| self.home.join(p))
    }
    fn rooted(&self, path: &str) -> Result<(super::rooted::Root, String), String> {
        let path = self.expand(path);
        for root in &self.roots {
            let root = self.expand(root.to_str().ok_or("根目錄不是 UTF-8")?);
            if let Ok(relative) = path.strip_prefix(&root) {
                let relative = relative.to_str().ok_or("路徑不是 UTF-8")?;
                let opened = super::rooted::Root::open(&root).map_err(|e| format!("{e:?}"))?;
                return Ok((opened, relative.to_owned()));
            }
        }
        Err("副本不在允許的根目錄內".into())
    }
    fn systemctl(&self, args: &[&str]) -> Result<std::process::Output, String> {
        let output = std::process::Command::new(&self.systemctl)
            .arg("--user")
            .args(args)
            .output()
            .map_err(|e| e.to_string())?;
        if !output.status.success() {
            return Err(format!("systemctl 失敗：{}", output.status));
        }
        Ok(output)
    }
    fn process_identity(
        dir: &std::path::Path,
        stat: &mut String,
    ) -> Result<Option<(char, u64, u32)>, String> {
        use std::io::Read;
        use std::os::unix::fs::MetadataExt;
        let result = (|| -> std::io::Result<_> {
            stat.clear();
            crate::platform::unix::open_proc(dir.join("stat"))?.read_to_string(stat)?;
            Ok(std::fs::metadata(dir)?.uid())
        })();
        match result {
            Ok(uid) => {
                let (state, ticks) = parse_process_stat(stat)?;
                Ok(Some((state, ticks, uid)))
            }
            Err(e)
                if e.kind() == std::io::ErrorKind::NotFound
                    || e.raw_os_error() == Some(libc::ESRCH) =>
            {
                Ok(None)
            }
            Err(e) => Err(e.to_string()),
        }
    }
}

#[cfg(target_os = "linux")]
impl HostOpsPort for SystemHostOpsPort {
    fn unit(&mut self, unit: &str, wants: Option<&str>) -> Result<HostUnitRecord, String> {
        let output = self.systemctl(&[
            "show",
            "--property=UnitFileState,LoadState",
            "--property=ActiveState",
            "--property=MainPID",
            "--",
            unit,
        ])?;
        let text = std::str::from_utf8(&output.stdout).map_err(|e| e.to_string())?;
        let mut fields = HashMap::new();
        for line in text.lines() {
            let (k, v) = line.split_once('=').ok_or("systemctl 輸出錯誤")?;
            if fields.insert(k, v).is_some() {
                return Err("systemctl 欄位重複".into());
            }
        }
        let get = |k| {
            fields
                .get(k)
                .copied()
                .filter(|v| !v.is_empty())
                .ok_or_else(|| format!("缺少 systemctl 欄位：{k}"))
        };
        let wants_exists = wants
            .map(|p| match std::fs::symlink_metadata(self.expand(p)) {
                Ok(_) => Ok(true),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
                Err(e) => Err(e.to_string()),
            })
            .transpose()?;
        Ok(HostUnitRecord {
            facts: super::cortex_disable::UnitFacts {
                unit_file_state: if fields.get("LoadState") == Some(&"not-found") {
                    "not-found".into()
                } else {
                    get("UnitFileState")?.into()
                },
                active_state: get("ActiveState")?.into(),
                wants_exists,
            },
            main_pid: fields
                .get("MainPID")
                .map_or(Ok(0), |v| v.parse().map_err(|_| "MainPID 格式錯誤"))?,
        })
    }
    fn stop_disable(&mut self, unit: &str) -> Result<(), String> {
        self.systemctl(&["disable", "--now", "--", unit])
            .map(|_| ())
    }
    fn enable(&mut self, unit: &str) -> Result<(), String> {
        self.systemctl(&["enable", "--", unit]).map(|_| ())
    }
    fn start(&mut self, unit: &str) -> Result<(), String> {
        self.systemctl(&["start", "--", unit]).map(|_| ())
    }
    fn processes(&mut self) -> Result<Vec<HostProcessRecord>, String> {
        use std::io::Read;
        let boot =
            parse_boot_time(&std::fs::read_to_string("/proc/stat").map_err(|e| e.to_string())?)?;
        let hz = rustix::param::clock_ticks_per_second();
        // procfs 回報的大小常為零。逐次重讀兩側的身分，僅重用暫存空間。
        let mut stat = String::with_capacity(512);
        let mut command = Vec::with_capacity(1024);
        let mut records = Vec::new();
        for entry in std::fs::read_dir("/proc").map_err(|e| e.to_string())? {
            let entry = entry.map_err(|e| e.to_string())?;
            let Some(pid) = entry
                .file_name()
                .to_str()
                .and_then(|s| s.parse::<u32>().ok())
            else {
                continue;
            };
            let dir = entry.path();
            let Some((state, ticks, uid)) = Self::process_identity(&dir, &mut stat)? else {
                continue;
            };
            if state == 'Z' {
                continue;
            }
            command.clear();
            match crate::platform::unix::open_proc(dir.join("cmdline"))
                .and_then(|mut f| f.read_to_end(&mut command))
            {
                Ok(_) => {}
                Err(e)
                    if e.kind() == std::io::ErrorKind::NotFound
                        || e.raw_os_error() == Some(libc::ESRCH) =>
                {
                    continue
                }
                Err(e) => return Err(e.to_string()),
            };
            if !matches!(Self::process_identity(&dir, &mut stat)?, Some((next_state, next_ticks, next_uid)) if next_state != 'Z' && next_ticks == ticks && next_uid == uid)
            {
                continue;
            }
            let command_line = String::from_utf8_lossy(&command)
                .replace('\0', " ")
                .trim()
                .to_string();
            records.push(HostProcessRecord {
                pid,
                uid,
                command_line,
                started_ticks: ticks,
                started_unix: unix_start_time(boot, ticks, hz)?,
            });
        }
        self.observed.clear();
        self.observed
            .extend(records.iter().map(|p| ((p.pid, p.started_ticks), p.uid)));
        Ok(records)
    }
    fn stop_process(&mut self, pid: u32, started_ticks: u64) -> Result<(), String> {
        let dir = std::path::PathBuf::from(format!("/proc/{pid}"));
        let mut stat = String::with_capacity(512);
        let Some((state, ticks, uid)) = Self::process_identity(&dir, &mut stat)? else {
            return Ok(());
        };
        let expected = self
            .observed
            .get(&(pid, started_ticks))
            .ok_or("程序未經觀察")?;
        if ticks != started_ticks || uid != *expected {
            return Err("程序身分已改變".into());
        }
        if state == 'Z' {
            return Ok(());
        }
        crate::platform::unix::kill_release_process(pid).map_err(|e| e.to_string())?;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        loop {
            match Self::process_identity(&dir, &mut stat)? {
                None => return Ok(()),
                Some((state, ticks, _)) if state == 'Z' || ticks != started_ticks => return Ok(()),
                _ => {}
            }
            if std::time::Instant::now() >= deadline {
                return Err("程序停止逾時".into());
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }
    fn import_succeeds(&mut self, python: &str, module: &str) -> Result<bool, String> {
        if !module.split('.').all(|part| {
            let mut chars = part.chars();
            chars
                .next()
                .is_some_and(|c| c == '_' || c.is_ascii_alphabetic())
                && chars.all(|c| c == '_' || c.is_ascii_alphanumeric())
        }) {
            return Err("模組名稱錯誤".into());
        }
        let status = std::process::Command::new(self.expand(python))
            .args([
                "-I",
                "-B",
                "-c",
                "import importlib, sys; importlib.import_module(sys.argv[1])",
                module,
            ])
            .stdout(std::process::Stdio::null())
            .status()
            .map_err(|e| e.to_string())?;
        Ok(status.success())
    }
    fn content_hits(&mut self, path: &str, forbidden: &[String]) -> Result<Vec<String>, String> {
        use std::io::Read;
        use std::os::fd::AsRawFd;
        use std::os::unix::fs::OpenOptionsExt;
        use std::path::Component;
        let path = self.expand(path);
        let mut components = path.components();
        if components.next() != Some(Component::RootDir) {
            return Err("內容檢查路徑必須為絕對路徑".into());
        }
        let names = components
            .map(|component| match component {
                Component::Normal(name) => Ok(name),
                _ => Err("內容檢查路徑無效"),
            })
            .collect::<Result<Vec<_>, _>>()?;
        let (name, parents) = names.split_last().ok_or("內容檢查路徑無效")?;
        let mut directory = std::fs::File::open("/").map_err(|e| e.to_string())?;
        for parent in parents {
            let anchored =
                std::path::PathBuf::from(format!("/proc/self/fd/{}", directory.as_raw_fd()));
            directory = std::fs::OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_NONBLOCK)
                .open(anchored.join(parent))
                .map_err(|e| e.to_string())?;
        }
        let anchored = std::path::PathBuf::from(format!("/proc/self/fd/{}", directory.as_raw_fd()));
        let mut content = String::new();
        std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(anchored.join(name))
            .map_err(|e| e.to_string())?
            .read_to_string(&mut content)
            .map_err(|e| e.to_string())?;
        Ok(forbidden
            .iter()
            .filter(|s| content.contains(s.as_str()))
            .cloned()
            .collect())
    }
    fn copy(&mut self, path: &str) -> Result<HostCopyRecord, String> {
        let (root, relative) = self.rooted(path)?;
        let (device, inode, mode) = root.mode(&relative).map_err(|e| format!("{e:?}"))?;
        Ok(HostCopyRecord {
            device,
            inode,
            mode,
        })
    }
    fn set_copy_mode(
        &mut self,
        path: &str,
        device: u64,
        inode: u64,
        mode: u32,
    ) -> Result<u32, String> {
        let (root, relative) = self.rooted(path)?;
        root.set_mode(&relative, device, inode, mode)
            .map_err(|e| format!("{e:?}"))
    }
}
