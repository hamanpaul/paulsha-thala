//! cortex live writer 只讀偵測與 LegacyScanRecord 組合（M6 D1-2，設計 §3.4 第 5～7 點）。
//!
//! writer 訊號有三種：flock 鎖被持有（以 `/proc/locks` 的 inode 被動比對，不取鎖、不建鎖檔）、
//! 命令列含 `paulsha_cortex` 的程序、systemd 中處於活動狀態的 cortex 單元。
//! 實際的 `/proc` 與 `systemctl` 存取在 [`WriterProbePort`] 後面，測試用假資料驅動。
//! 任何來源無法確認都回傳錯誤，不得補成零。只讀：不寫入、不刪除、不建立任何檔案。
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use thala_domain::replacement_fence::LegacyScanRecord;

use super::cortex_effects::{scan_cortex_effects, ControlRef, EffectKind};
use super::cortex_scan::{
    err, scan_cortex_root_with_rulings, CortexOwnerRulingRecord, CortexScanError,
    CortexUndecidedRecord,
};

const CORTEX_MARK: &str = "paulsha_cortex";
const ACTIVE_STATES: &[&str] = &["active", "activating", "reloading", "deactivating"];
const KNOWN_STATES: &[&str] = &[
    "active",
    "activating",
    "reloading",
    "deactivating",
    "inactive",
    "failed",
    "maintenance",
    "refreshing",
];
const SYSTEM_UNITS: &[&str] = &[
    "cortex-manager.service",
    "cortex-monitor.service",
    "cortex-egress-proxy.service",
];
const USER_UNIT_SUFFIXES: &[&str] = &["-manager.service", "-manager.timer", "-monitor.service"];

/// 一個 authority 根：coordinator 目錄加上 control 宣告。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CortexAuthorityRef {
    pub coordinator: PathBuf,
    pub control: ControlRef,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub owner_rulings: Vec<CortexOwnerRulingRecord>,
}

/// 可替換的系統存取介面（`/proc`、`/proc/locks`、systemctl、檔案 inode）。
pub trait WriterProbePort {
    /// 檔案的 inode；檔案不存在回 `Ok(None)`。
    fn inode_of(&self, path: &Path) -> Result<Option<u64>, String>;
    /// `/proc/locks` 全文。
    fn proc_locks(&self) -> Result<String, String>;
    /// 目前所有程序的 pid。
    fn list_pids(&self) -> Result<Vec<u32>, String>;
    /// 程序命令列原始位元組（NUL 分隔）；程序已結束回 `Ok(None)`，權限不足等回錯誤。
    fn cmdline(&self, pid: u32) -> Result<Option<Vec<u8>>, String>;
    /// `systemctl list-units --all --plain --no-legend`（user 為 true 時加 `--user`）的輸出。
    fn list_units(&self, user: bool) -> Result<String, String>;
}

/// 真實系統介面；僅 Linux 支援，其他平台每個方法都回「不支援」。
pub struct SystemProbePort;

#[cfg(not(target_os = "linux"))]
impl WriterProbePort for SystemProbePort {
    fn inode_of(&self, _: &Path) -> Result<Option<u64>, String> {
        Err("不支援：live writer 偵測只支援 Linux".into())
    }
    fn proc_locks(&self) -> Result<String, String> {
        Err("不支援：live writer 偵測只支援 Linux".into())
    }
    fn list_pids(&self) -> Result<Vec<u32>, String> {
        Err("不支援：live writer 偵測只支援 Linux".into())
    }
    fn cmdline(&self, _: u32) -> Result<Option<Vec<u8>>, String> {
        Err("不支援：live writer 偵測只支援 Linux".into())
    }
    fn list_units(&self, _: bool) -> Result<String, String> {
        Err("不支援：live writer 偵測只支援 Linux".into())
    }
}

#[cfg(target_os = "linux")]
impl WriterProbePort for SystemProbePort {
    fn inode_of(&self, path: &Path) -> Result<Option<u64>, String> {
        use std::os::unix::fs::MetadataExt;
        match std::fs::metadata(path) {
            Ok(m) => Ok(Some(m.ino())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(format!("無法讀取鎖檔 metadata：{e}")),
        }
    }
    fn proc_locks(&self) -> Result<String, String> {
        use std::io::Read;
        let mut text = String::with_capacity(rustix::param::page_size());
        std::fs::File::open("/proc/locks")
            .and_then(|mut file| file.read_to_string(&mut text))
            .map_err(|e| format!("無法讀取 /proc/locks：{e}"))?;
        Ok(text)
    }
    fn list_pids(&self) -> Result<Vec<u32>, String> {
        let rd = std::fs::read_dir("/proc").map_err(|e| format!("無法列出 /proc：{e}"))?;
        let mut pids = Vec::new();
        for ent in rd {
            let ent = ent.map_err(|e| format!("無法列出 /proc：{e}"))?;
            if let Some(pid) = ent.file_name().to_str().and_then(|s| s.parse::<u32>().ok()) {
                pids.push(pid);
            }
        }
        Ok(pids)
    }
    fn cmdline(&self, pid: u32) -> Result<Option<Vec<u8>>, String> {
        match crate::platform::unix::read_proc_bytes(&format!("/proc/{pid}/cmdline")) {
            Ok(b) => Ok(Some(b)),
            Err(e)
                if e.kind() == std::io::ErrorKind::NotFound
                    || e.raw_os_error() == Some(libc::ESRCH) =>
            {
                Ok(None)
            }
            Err(e) => Err(format!("無法讀取 pid {pid} 的命令列：{e}")),
        }
    }
    fn list_units(&self, user: bool) -> Result<String, String> {
        let mut cmd = std::process::Command::new("systemctl");
        if user {
            cmd.arg("--user");
        }
        cmd.args([
            "list-units",
            "--all",
            "--plain",
            "--no-legend",
            "--no-pager",
            "--full",
        ]);
        let out = cmd
            .output()
            .map_err(|e| format!("無法執行 systemctl：{e}"))?;
        if !out.status.success() {
            return Err(format!("systemctl 失敗：{}", out.status));
        }
        String::from_utf8(out.stdout).map_err(|_| "systemctl 輸出不是 UTF-8".to_string())
    }
}

fn probe_err<T>(path: &str, reason: String) -> Result<T, CortexScanError> {
    err(Path::new(path), reason)
}

// Linux 依位置接續列出 /proc/locks。換頁時若前方有其他鎖釋放，下一批
// 可能漏掉一直持有的鎖。跨頁時曾連續兩次讀到完全相同的漏列清單，
// 因此至少核對兩組。設讀取上限，避免無關程序持續上鎖時讓安裝一直等候。
pub(super) fn lock_holders(
    existing: &[(PathBuf, u64)],
    mut read: impl FnMut() -> Result<String, String>,
) -> Result<BTreeSet<(usize, u32)>, String> {
    const MAX_SCANS: usize = 8;
    let mut previous = String::new();
    let mut matches = BTreeSet::new();
    #[cfg(target_os = "linux")]
    let page = rustix::param::page_size();
    #[cfg(not(target_os = "linux"))]
    let page = usize::MAX;
    for scan in 1..=MAX_SCANS {
        let text = read()?;
        if text == previous {
            if text.len() < page || scan >= 4 {
                break;
            }
            continue;
        }
        // 保留原本的路徑次序與 PID 去重，無關的 inode 不必收集。
        for line in text.lines() {
            let mut fields = line.split_whitespace();
            if fields.next().is_none() {
                continue;
            }
            let bad = || format!("無法解析 /proc/locks 行：{line}");
            let kind = fields.next().ok_or_else(bad)?;
            if kind == "->" {
                continue; // 等待者不是持有者
            }
            let pid = fields.nth(2).ok_or_else(bad)?;
            let file = fields.next().ok_or_else(bad)?;
            if kind != "FLOCK" {
                continue;
            }
            let pid: u32 = pid.parse().map_err(|_| bad())?;
            let ino: u64 = file
                .rsplit(':')
                .next()
                .and_then(|s| s.parse().ok())
                .ok_or_else(bad)?;
            for (index, (_, expected)) in existing.iter().enumerate() {
                if *expected == ino {
                    matches.insert((index, pid));
                }
            }
        }
        // 先確認後續各列沒有解碼錯誤。不同掃描的持有者不混在同一份結果。
        if !matches.is_empty() {
            break;
        }
        previous = text;
    }
    Ok(matches)
}

/// 偵測某根的三個鎖是否被持有。
pub fn detect_lock_writers(
    probe: &dyn WriterProbePort,
    coordinator: &Path,
    control: &ControlRef,
) -> Result<Vec<String>, CortexScanError> {
    let mut paths = vec![
        coordinator.join("jobs.json.transaction.lock"),
        coordinator.join("delivery-journal.json.lock"),
    ];
    if let ControlRef::Dir(c) = control {
        paths.push(c.join("manager.lock"));
    }
    let mut existing = Vec::new();
    for p in paths {
        match probe.inode_of(&p) {
            Ok(Some(ino)) => existing.push((p, ino)),
            Ok(None) => {}
            Err(e) => return err(&p, e),
        }
    }
    if existing.is_empty() {
        return Ok(Vec::new());
    }
    let holders =
        lock_holders(&existing, || probe.proc_locks()).or_else(|e| probe_err("/proc/locks", e))?;
    Ok(holders
        .into_iter()
        .map(|(index, pid)| format!("lock:{} pid={pid}", existing[index].0.display()))
        .collect())
}

/// 從命令列取出 cortex 模組名（去除參數值）；不含 `paulsha_cortex` 回 None。
fn cortex_module(cmdline: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(cmdline);
    text.split('\0').find_map(|arg| {
        let at = arg.find(CORTEX_MARK)?;
        let name: String = arg[at..]
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '.')
            .collect();
        Some(name)
    })
}

/// 掃描所有程序命令列，含 paulsha_cortex 者為 writer。
pub fn detect_process_writers(probe: &dyn WriterProbePort) -> Result<Vec<String>, CortexScanError> {
    let mut pids = probe.list_pids().or_else(|e| probe_err("/proc", e))?;
    pids.sort_unstable();
    let mut out = Vec::new();
    for pid in pids {
        let raw = probe
            .cmdline(pid)
            .or_else(|e| probe_err(&format!("/proc/{pid}/cmdline"), e))?;
        if let Some(m) = raw.as_deref().and_then(cortex_module) {
            out.push(format!("process:pid={pid} module={m}"));
        }
    }
    Ok(out)
}

fn is_cortex_unit(name: &str, user: bool) -> bool {
    let job = (name.starts_with("cortex-job")
        || name.starts_with("cortex-reviewer-job@")
        || name.starts_with("cortex-gate-job@"))
        && name.ends_with(".service");
    if user {
        job || ((name.starts_with("cortex-") || name.starts_with("hippo-"))
            && USER_UNIT_SUFFIXES.iter().any(|s| name.ends_with(s)))
    } else {
        job || SYSTEM_UNITS.contains(&name)
    }
}

/// 以 systemctl（system 與 user 層）列出活動中的 cortex 單元。
pub fn detect_systemd_writers(probe: &dyn WriterProbePort) -> Result<Vec<String>, CortexScanError> {
    let mut out = Vec::new();
    for (user, scope) in [(false, "system"), (true, "user")] {
        let text = probe
            .list_units(user)
            .or_else(|e| probe_err(&format!("systemctl:{scope}"), e))?;
        for line in text.lines().filter(|l| !l.trim().is_empty()) {
            let mut f: Vec<&str> = line.split_whitespace().collect();
            if matches!(f.first(), Some(&"●") | Some(&"*") | Some(&"○") | Some(&"×")) {
                f.remove(0);
            }
            if f.len() < 4 || !KNOWN_STATES.contains(&f[2]) {
                return probe_err(
                    &format!("systemctl:{scope}"),
                    format!("無法解析 systemctl 輸出行：{line}"),
                );
            }
            if is_cortex_unit(f[0], user) && ACTIVE_STATES.contains(&f[2]) {
                out.push(format!("systemd:{scope}:{} state={}", f[0], f[2]));
            }
        }
    }
    Ok(out)
}

/// 單根的完整 writer 偵測：鎖＋程序＋systemd。
pub fn detect_live_writers(
    probe: &dyn WriterProbePort,
    coordinator: &Path,
    control: &ControlRef,
) -> Result<Vec<String>, CortexScanError> {
    let mut out = detect_lock_writers(probe, coordinator, control)?;
    out.extend(detect_process_writers(probe)?);
    out.extend(detect_systemd_writers(probe)?);
    Ok(out)
}

fn claim_label(r: &CortexUndecidedRecord) -> String {
    format!(
        "root:{} repo:{} work:{} runs:{} slice:{} reason:{}",
        r.root.display(),
        r.repo.as_deref().unwrap_or("-"),
        r.work_id.as_deref().unwrap_or("-"),
        r.run_ids.join(","),
        r.slice_id.as_deref().unwrap_or("-"),
        r.reason.code()
    )
}

/// 掃描所有 authority 根並組成 LegacyScanRecord；任一來源錯誤整體回傳錯誤。
pub fn scan_legacy_roots(
    probe: &dyn WriterProbePort,
    roots: &[CortexAuthorityRef],
) -> Result<LegacyScanRecord, CortexScanError> {
    if roots.is_empty() {
        return err(Path::new(""), "authority 根清單為空");
    }
    let mut claims = Vec::new();
    let mut attempts: u64 = 0;
    let mut effects: u64 = 0;
    let mut settled_by_ruling = Vec::new();
    let mut writers = Vec::new();
    for r in roots {
        let view = scan_cortex_root_with_rulings(&r.coordinator, &r.owner_rulings)?;
        if !view.owner_rulings_unused.is_empty() {
            let ids = view
                .owner_rulings_unused
                .iter()
                .map(|r| r.run_id.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            return err(&r.coordinator, format!("未套用的 owner 裁決 run_id：{ids}"));
        }
        let eff = scan_cortex_effects(&r.coordinator, &r.control)?;
        claims.extend(view.undecided.iter().map(claim_label));
        attempts += view.active_attempt_count() as u64;
        let applied: BTreeSet<&str> = view
            .owner_rulings_applied
            .iter()
            .map(|r| r.run_id.as_str())
            .collect();
        for e in &eff.pending {
            let settled = e.kind == EffectKind::DeliveryNotDone
                && e.detail.as_deref() == Some("merged")
                && e.id.as_deref().is_some_and(|id| applied.contains(id));
            if settled {
                settled_by_ruling.push(format!(
                    "{} phase=merged",
                    e.id.as_deref().unwrap_or_default()
                ));
            } else {
                effects += 1;
            }
        }
        writers.extend(detect_lock_writers(probe, &r.coordinator, &r.control)?);
    }
    // 程序與 systemd 是全機訊號，只偵測一次。
    writers.extend(detect_process_writers(probe)?);
    writers.extend(detect_systemd_writers(probe)?);
    let conv = |n: u64, what: &str| {
        u32::try_from(n).or_else(|_| err(Path::new(""), format!("{what}數量超出範圍")))
    };
    let scanned_unix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .or_else(|_| err(Path::new(""), "系統時鐘早於 epoch"))?
        .as_secs();
    Ok(LegacyScanRecord {
        non_terminal_claims: claims,
        active_attempts: conv(attempts, "active attempt")?,
        pending_effects: conv(effects, "pending effects")?,
        live_writers: writers,
        scanned_unix,
        settled_by_ruling,
    })
}
