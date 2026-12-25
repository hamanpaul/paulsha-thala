//! cortex 未收斂外部效果只讀掃描（M6 D1-2，設計 §3.4 四個零的讀取契約）。
//!
//! 輸入 coordinator 目錄與 control 目錄（兩者是兄弟目錄，不能互相推導，
//! 呼叫端必須明列；沒有 control 目錄時要明確宣告 `ControlRef::None`）。
//! 掃描器不猜、不用檔案時間：任何無法讀取、格式損壞、版本不支援都回傳錯誤，
//! 不得回傳空清單或零。選用檔案不存在視為該類沒有項目。只讀：不寫入、不刪除、不改權限。
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;

use super::cortex_scan::{err, CortexScanError};

const JOURNAL_SCHEMA: &str = "cortex-delivery-journal/v1";
const JOURNAL_ROW_FIELDS: &[&str] = &[
    "run_id",
    "claim_key",
    "snapshot_hash",
    "source_revisions",
    "provider_revision",
    "authority_digest",
    "workflow_step_ids",
];
const REQUEST_FIELDS: &[&str] = &[
    "schema_version",
    "req_id",
    "type",
    "args",
    "requested_by",
    "created_at",
];
const SPEC_FIELDS: &[&str] = &[
    "spec_version",
    "instance",
    "job_id",
    "unit",
    "command",
    "working_directory",
    "log_path",
    "env",
];
const TRANSACTION_DIRS: &[&str] = &["planning-transactions", "workflow-report-transactions"];

/// control 目錄的宣告。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ControlRef {
    /// 呼叫端明確宣告此根沒有 control 目錄。
    None,
    Dir(PathBuf),
}

/// 外部效果種類（宣告順序即輸出排序）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum EffectKind {
    ControlRequestPending,
    DeliveryNotDone,
    TransactionUnconverged,
    TempResidue,
    QuotaReservationOpen,
    JobSpecUnmatched,
    CommitBundlePartial,
}

impl EffectKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ControlRequestPending => "control_request_pending",
            Self::DeliveryNotDone => "delivery_not_done",
            Self::TransactionUnconverged => "transaction_unconverged",
            Self::TempResidue => "temp_residue",
            Self::QuotaReservationOpen => "quota_reservation_open",
            Self::JobSpecUnmatched => "job_spec_unmatched",
            Self::CommitBundlePartial => "commit_bundle_partial",
        }
    }
}

/// 路徑所屬的根。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum EffectRootKind {
    Coordinator,
    Control,
}

/// 一筆未收斂的外部效果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingEffectRecord {
    pub kind: EffectKind,
    pub root: EffectRootKind,
    /// 相對於所屬根的路徑（以 `/` 分隔）。
    pub path: String,
    /// 原因碼。
    pub reason: String,
    /// journal 的 run_id 或預留的 reservation_id。
    pub id: Option<String>,
    /// delivery_not_done 的 phase（沒有 ship 為 `no_ship`）、預留的最終狀態。
    pub detail: Option<String>,
}

/// 已處理（done 有同名檔）的殘留 control request，不計入總數。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResidualRequestRecord {
    pub path: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CortexEffectsView {
    pub control: ControlRef,
    pub pending: Vec<PendingEffectRecord>,
    pub residual: Vec<ResidualRequestRecord>,
}

impl CortexEffectsView {
    /// 未收斂外部效果總數（不含 residual）。
    pub fn total(&self) -> usize {
        self.pending.len()
    }
}

struct Entry {
    name: String,
    path: PathBuf,
    is_dir: bool,
}

/// 列目錄（依名稱排序）；`optional` 時目錄不存在回 `Ok(None)`。
fn list_dir(dir: &Path, optional: bool) -> Result<Option<Vec<Entry>>, CortexScanError> {
    let rd = match fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(e) if optional && e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return err(dir, format!("無法讀取目錄：{e}")),
    };
    let mut out = Vec::new();
    for ent in rd {
        let ent = match ent {
            Ok(e) => e,
            Err(e) => return err(dir, format!("無法讀取目錄項：{e}")),
        };
        let ft = match ent.file_type() {
            Ok(t) => t,
            Err(e) => return err(&ent.path(), format!("無法取得檔案型別：{e}")),
        };
        out.push(Entry {
            name: ent.file_name().to_string_lossy().into_owned(),
            path: ent.path(),
            is_dir: ft.is_dir(),
        });
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(Some(out))
}

fn read_json(path: &Path) -> Result<Value, CortexScanError> {
    let bytes = match fs::read(path) {
        Ok(b) => b,
        Err(e) => return err(path, format!("無法讀取：{e}")),
    };
    match serde_json::from_slice(&bytes) {
        Ok(v) => Ok(v),
        Err(e) => err(path, format!("不是合法 JSON：{e}")),
    }
}

fn read_json_object(path: &Path) -> Result<Value, CortexScanError> {
    let v = read_json(path)?;
    if v.is_object() {
        Ok(v)
    } else {
        err(path, "頂層不是 JSON 物件")
    }
}

fn need_fields(
    path: &Path,
    obj: &Value,
    what: &str,
    fields: &[&str],
) -> Result<(), CortexScanError> {
    for f in fields {
        if obj.get(*f).is_none() {
            return err(path, format!("{what} 缺少必要欄位 {f}"));
        }
    }
    Ok(())
}

fn need_str<'a>(
    path: &Path,
    obj: &'a Value,
    what: &str,
    key: &str,
) -> Result<&'a str, CortexScanError> {
    match obj.get(key).and_then(Value::as_str) {
        Some(s) => Ok(s),
        None => err(path, format!("{what} 欄位 {key} 不是字串")),
    }
}

fn need_version(path: &Path, obj: &Value, what: &str, key: &str) -> Result<(), CortexScanError> {
    match obj.get(key).and_then(Value::as_u64) {
        Some(1) => Ok(()),
        _ => err(path, format!("{what} 的 {key} 必須是整數 1（版本不支援）")),
    }
}

fn is_hidden_tmp(name: &str) -> bool {
    name.starts_with('.') && name.ends_with(".tmp")
}

fn is_coordinator_temp(name: &str) -> bool {
    (name.starts_with(".jobs.json.") && (name.ends_with(".tmp") || name.ends_with(".rollback.bak")))
        || (name.starts_with(".delivery-journal.json.") && name.ends_with(".tmp"))
}

fn effect(
    kind: EffectKind,
    root: EffectRootKind,
    path: String,
    reason: &str,
    id: Option<String>,
    detail: Option<String>,
) -> PendingEffectRecord {
    PendingEffectRecord {
        kind,
        root,
        path,
        reason: reason.to_string(),
        id,
        detail,
    }
}

fn scan_control(
    control: &Path,
    pending: &mut Vec<PendingEffectRecord>,
    residual: &mut Vec<ResidualRequestRecord>,
) -> Result<(), CortexScanError> {
    list_dir(control, false)?;
    let done: BTreeSet<String> = match list_dir(&control.join("done"), true)? {
        Some(es) => es.into_iter().map(|e| e.name).collect(),
        None => BTreeSet::new(),
    };
    for sub in ["requests", "done"] {
        let Some(es) = list_dir(&control.join(sub), true)? else {
            continue;
        };
        for e in es {
            if is_hidden_tmp(&e.name) {
                pending.push(effect(
                    EffectKind::TempResidue,
                    EffectRootKind::Control,
                    format!("{sub}/{}", e.name),
                    "control_tmp_residue",
                    None,
                    None,
                ));
                continue;
            }
            if sub != "requests"
                || e.is_dir
                || !e.name.ends_with(".json")
                || e.name.starts_with('.')
            {
                continue;
            }
            let v = read_json_object(&e.path)?;
            need_fields(&e.path, &v, "control request", REQUEST_FIELDS)?;
            need_version(&e.path, &v, "control request", "schema_version")?;
            for f in ["req_id", "type", "requested_by", "created_at"] {
                need_str(&e.path, &v, "control request", f)?;
            }
            let rel = format!("requests/{}", e.name);
            if done.contains(&e.name) {
                residual.push(ResidualRequestRecord {
                    path: rel,
                    reason: "request_already_done".into(),
                });
            } else {
                let id = need_str(&e.path, &v, "control request", "req_id")?.to_string();
                pending.push(effect(
                    EffectKind::ControlRequestPending,
                    EffectRootKind::Control,
                    rel,
                    "request_without_done",
                    Some(id),
                    None,
                ));
            }
        }
    }
    Ok(())
}

fn scan_journal(
    root: &Path,
    pending: &mut Vec<PendingEffectRecord>,
) -> Result<(), CortexScanError> {
    let jp = root.join("delivery-journal.json");
    match fs::symlink_metadata(&jp) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return err(&jp, format!("無法讀取：{e}")),
        Ok(_) => {}
    }
    let v = read_json_object(&jp)?;
    if v.get("schema").and_then(Value::as_str) != Some(JOURNAL_SCHEMA) {
        return err(&jp, format!("journal schema 必須是 {JOURNAL_SCHEMA}"));
    }
    let Some(runs) = v.get("runs").and_then(Value::as_object) else {
        return err(&jp, "journal 缺少物件欄位 runs");
    };
    for row in runs.values() {
        if !row.is_object() {
            return err(&jp, "journal runs 的列不是物件");
        }
        need_fields(&jp, row, "journal 列", JOURNAL_ROW_FIELDS)?;
        let run_id = need_str(&jp, row, "journal 列", "run_id")?;
        need_str(&jp, row, "journal 列", "claim_key")?;
        need_str(&jp, row, "journal 列", "snapshot_hash")?;
        let phase = match row.get("ship") {
            None | Some(Value::Null) => "no_ship".to_string(),
            Some(s) if s.is_object() => need_str(&jp, s, "journal ship", "phase")?.to_string(),
            Some(_) => return err(&jp, "journal 列的 ship 不是物件"),
        };
        if phase != "done" {
            pending.push(effect(
                EffectKind::DeliveryNotDone,
                EffectRootKind::Coordinator,
                "delivery-journal.json".into(),
                "delivery_not_done",
                Some(run_id.to_string()),
                Some(phase),
            ));
        }
    }
    Ok(())
}

fn scan_quota(root: &Path, pending: &mut Vec<PendingEffectRecord>) -> Result<(), CortexScanError> {
    let p = root.join("quota-reservations/reservations.jsonl");
    let text = match fs::read_to_string(&p) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return err(&p, format!("無法讀取：{e}")),
    };
    // 依首次出現順序保存；值為 (下一個 sequence, 狀態)。
    let mut order: Vec<String> = Vec::new();
    let mut states: BTreeMap<String, (u64, &'static str)> = BTreeMap::new();
    for (i, line) in text.lines().enumerate() {
        let n = i + 1;
        let ev: Value = match serde_json::from_str(line) {
            Ok(v) => v,
            Err(e) => return err(&p, format!("第 {n} 行不是合法 JSON：{e}")),
        };
        if !ev.is_object() {
            return err(&p, format!("第 {n} 行不是 JSON 物件"));
        }
        need_version(&p, &ev, &format!("第 {n} 行"), "schema_version")?;
        let kind = need_str(&p, &ev, &format!("第 {n} 行"), "kind")?;
        let rid = need_str(&p, &ev, &format!("第 {n} 行"), "reservation_id")?;
        let Some(seq) = ev.get("sequence").and_then(Value::as_u64) else {
            return err(&p, format!("第 {n} 行缺少整數 sequence"));
        };
        let cur = states.get(rid).copied();
        let expect = cur.map_or(0, |(s, _)| s);
        if seq != expect {
            return err(
                &p,
                format!("第 {n} 行 {rid} 的 sequence 為 {seq}，應為 {expect}（必須從 0 連號）"),
            );
        }
        let state = cur.map(|(_, s)| s);
        let next: &'static str = match (kind, state) {
            ("reserve", None) => "reserved",
            ("reserve", Some(_)) => return err(&p, format!("第 {n} 行 {rid} 重複 reserve")),
            ("bind" | "renew" | "release" | "settle" | "reconcile", None) => {
                return err(&p, format!("第 {n} 行 {rid} 的首個事件必須是 reserve"))
            }
            ("bind" | "renew" | "release" | "settle" | "reconcile", Some(s))
                if s == "settled" || s == "released" =>
            {
                return err(&p, format!("第 {n} 行 {rid} 在 {s} 之後不得再有事件"))
            }
            ("bind", Some("reserved")) => "bound",
            ("renew", Some("reserved")) => "reserved",
            ("release", Some("reserved")) => "released",
            ("settle", Some("bound")) => "settled",
            ("reconcile", Some(s)) => match ev.get("resolution").and_then(Value::as_str) {
                Some("confirmed-terminated") => "released",
                Some("confirmed-alive") => s,
                Some(other) => {
                    return err(&p, format!("第 {n} 行未知 reconcile resolution：{other}"))
                }
                None => return err(&p, format!("第 {n} 行 reconcile 缺少 resolution")),
            },
            ("bind" | "renew" | "release" | "settle", Some(s)) => {
                return err(&p, format!("第 {n} 行 {rid} 的 {kind} 不得從 {s} 發生"))
            }
            (other, _) => return err(&p, format!("第 {n} 行未知 kind：{other}")),
        };
        if cur.is_none() {
            order.push(rid.to_string());
        }
        states.insert(rid.to_string(), (seq + 1, next));
    }
    for rid in order {
        let (_, s) = states[&rid];
        if s == "reserved" || s == "bound" {
            pending.push(effect(
                EffectKind::QuotaReservationOpen,
                EffectRootKind::Coordinator,
                "quota-reservations/reservations.jsonl".into(),
                "reservation_not_closed",
                Some(rid),
                Some(s.to_string()),
            ));
        }
    }
    Ok(())
}

fn registry_job_ids(root: &Path) -> Result<BTreeSet<String>, CortexScanError> {
    let jp = root.join("jobs.json");
    let v = read_json_object(&jp)?;
    if v.get("schema_version").and_then(Value::as_u64) != Some(2) {
        return err(&jp, "schema_version 必須是 2");
    }
    let Some(jobs) = v.get("jobs").and_then(Value::as_array) else {
        return err(&jp, "缺少 list 欄位 jobs");
    };
    let mut ids = BTreeSet::new();
    for j in jobs {
        ids.insert(need_str(&jp, j, "job", "job_id")?.to_string());
    }
    Ok(ids)
}

fn scan_job_specs(
    root: &Path,
    pending: &mut Vec<PendingEffectRecord>,
) -> Result<(), CortexScanError> {
    let Some(principals) = list_dir(&root.join("job-specs"), true)? else {
        return Ok(());
    };
    let mut specs: Vec<(String, String)> = Vec::new();
    for pr in principals.into_iter().filter(|e| e.is_dir) {
        for f in list_dir(&pr.path, false)?.unwrap_or_default() {
            if f.is_dir || !f.name.ends_with(".json") {
                continue;
            }
            let v = read_json_object(&f.path)?;
            need_fields(&f.path, &v, "job spec", SPEC_FIELDS)?;
            need_version(&f.path, &v, "job spec", "spec_version")?;
            let job_id = need_str(&f.path, &v, "job spec", "job_id")?.to_string();
            specs.push((format!("job-specs/{}/{}", pr.name, f.name), job_id));
        }
    }
    if specs.is_empty() {
        return Ok(());
    }
    let ids = registry_job_ids(root)?;
    for (rel, job_id) in specs {
        if !ids.contains(&job_id) {
            pending.push(effect(
                EffectKind::JobSpecUnmatched,
                EffectRootKind::Coordinator,
                rel,
                "job_id_not_in_registry",
                Some(job_id),
                None,
            ));
        }
    }
    Ok(())
}

fn walk_parts(
    dir: &Path,
    rel: &str,
    pending: &mut Vec<PendingEffectRecord>,
) -> Result<(), CortexScanError> {
    let Some(es) = list_dir(dir, true)? else {
        return Ok(());
    };
    for e in es {
        let r = format!("{rel}/{}", e.name);
        if e.is_dir {
            walk_parts(&e.path, &r, pending)?;
        } else if e.name.ends_with(".part") {
            pending.push(effect(
                EffectKind::CommitBundlePartial,
                EffectRootKind::Coordinator,
                r,
                "part_file_present",
                None,
                None,
            ));
        }
    }
    Ok(())
}

/// 掃描 coordinator 與 control 兩個根，列出所有未收斂的外部效果。
pub fn scan_cortex_effects(
    coordinator: &Path,
    control: &ControlRef,
) -> Result<CortexEffectsView, CortexScanError> {
    let mut pending = Vec::new();
    let mut residual = Vec::new();
    let top = list_dir(coordinator, false)?.unwrap_or_default();
    for e in top.iter().filter(|e| is_coordinator_temp(&e.name)) {
        pending.push(effect(
            EffectKind::TempResidue,
            EffectRootKind::Coordinator,
            e.name.clone(),
            "coordinator_temp_residue",
            None,
            None,
        ));
    }
    if let ControlRef::Dir(c) = control {
        scan_control(c, &mut pending, &mut residual)?;
    }
    scan_journal(coordinator, &mut pending)?;
    for d in TRANSACTION_DIRS {
        let Some(es) = list_dir(&coordinator.join(d), true)? else {
            continue;
        };
        for e in es
            .into_iter()
            .filter(|e| !e.is_dir && e.name.ends_with(".json"))
        {
            pending.push(effect(
                EffectKind::TransactionUnconverged,
                EffectRootKind::Coordinator,
                format!("{d}/{}", e.name),
                "transaction_file_present",
                None,
                None,
            ));
        }
    }
    scan_quota(coordinator, &mut pending)?;
    scan_job_specs(coordinator, &mut pending)?;
    walk_parts(
        &coordinator.join("commit-spool"),
        "commit-spool",
        &mut pending,
    )?;
    pending.sort_by(|a, b| (a.kind, a.root, &a.path, &a.id).cmp(&(b.kind, b.root, &b.path, &b.id)));
    residual.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(CortexEffectsView {
        control: control.clone(),
        pending,
        residual,
    })
}
