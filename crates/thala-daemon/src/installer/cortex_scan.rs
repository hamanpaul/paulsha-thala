//! cortex 未決工作只讀掃描器（M6 D1-2，設計 §3.3、§3.3.1、§3.4）。
//!
//! 輸入是一個 coordinator 目錄（authority 根），讀其中的 `jobs.json` 與 `evidence/`。
//! 掃描器不猜：任何無法證明 done 或 reject 的情況都列為未決並附原因碼與依據。
//! 本模組只處理 registry 與其證據檔；pending effects（control request、交付 journal、spool）
//! 與 live writer 由後續工作包處理，輸出**不**代表它們為零。
//! 只讀：不寫入、不刪除任何檔案。
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;
use sha2::{Digest, Sha256};

const ABANDON_DIR: &str = "work-abandon";
const RETIRE_DIR: &str = "work-retire-delivered";
const ABANDON_SCHEMA: &str = "cortex-work-abandon/v1";
const RETIRE_SCHEMAS: &[&str] = &[
    "cortex-work-retire-delivered/v1",
    "cortex-work-retire-delivered/v2",
];
const SLICE_STATES: &[&str] = &[
    "pending",
    "building",
    "dispatched",
    "running",
    "exited",
    "reviewing",
    "verified",
    "completed",
    "needs_human",
    "failed",
    "superseded",
];
const JOB_STATUSES: &[&str] = &["dispatched", "running", "exited", "failed"];
const WORKFLOW_STATUSES: &[&str] = &["ongoing", "done", "superseded"];

/// 掃描失敗：指出路徑與原因，不得以空結果取代。
#[derive(Debug, thiserror::Error)]
#[error("cortex 掃描失敗（{}）：{reason}", path.display())]
pub struct CortexScanError {
    pub path: PathBuf,
    pub reason: String,
}

pub(super) fn err<T>(path: &Path, reason: impl Into<String>) -> Result<T, CortexScanError> {
    Err(CortexScanError {
        path: path.to_path_buf(),
        reason: reason.into(),
    })
}

/// 未決原因碼。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CortexUndecidedReason {
    Ongoing,
    CompletionInvalid,
    PredecessorSourceChanged,
    PredecessorRetireOnly,
    PredecessorEvidenceInvalid,
    RetireOnly,
    NoEvidence,
    EvidenceInvalid,
    AbandonedWithPrRefs,
    CompletionMissing,
    /// slice 的 state（非 completed 或無法證明完成）。
    SliceState(String),
}

impl CortexUndecidedReason {
    pub fn code(&self) -> String {
        match self {
            Self::Ongoing => "ongoing".into(),
            Self::CompletionInvalid => "completion_invalid".into(),
            Self::PredecessorSourceChanged => "predecessor_source_changed".into(),
            Self::PredecessorRetireOnly => "predecessor_retire_only".into(),
            Self::PredecessorEvidenceInvalid => "predecessor_evidence_invalid".into(),
            Self::RetireOnly => "retire_only".into(),
            Self::NoEvidence => "no_evidence".into(),
            Self::EvidenceInvalid => "evidence_invalid".into(),
            Self::AbandonedWithPrRefs => "abandoned_with_pr_refs".into(),
            Self::CompletionMissing => "completion_missing".into(),
            Self::SliceState(s) => s.clone(),
        }
    }
}

/// 一筆未決：身分、原因碼、依據。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CortexUndecidedRecord {
    pub root: PathBuf,
    pub repo: Option<String>,
    pub work_id: Option<String>,
    pub run_ids: Vec<String>,
    pub slice_id: Option<String>,
    pub owner_identity: Option<String>,
    pub reason: CortexUndecidedReason,
    pub basis: String,
}

/// owner 對特定 run 與證據的裁決綁定。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CortexOwnerRulingRecord {
    pub ruling: String,
    pub run_id: String,
    pub retire_evidence_sha256: String,
}

/// 一個 authority 根的掃描結果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CortexScanView {
    pub root: PathBuf,
    pub done_works: usize,
    pub done_slices: usize,
    pub reject_works: usize,
    pub undecided: Vec<CortexUndecidedRecord>,
    pub active_attempt_job_ids: Vec<String>,
    pub owner_rulings_applied: Vec<CortexOwnerRulingRecord>,
    pub owner_rulings_unused: Vec<CortexOwnerRulingRecord>,
}

impl CortexScanView {
    pub fn done_count(&self) -> usize {
        self.done_works + self.done_slices
    }
    pub fn reject_count(&self) -> usize {
        self.reject_works
    }
    /// 未決總數＝未決工作數＋未決 slice 數。
    pub fn undecided_count(&self) -> usize {
        self.undecided.len()
    }
    pub fn active_attempt_count(&self) -> usize {
        self.active_attempt_job_ids.len()
    }
}

/// 以緊湊、鍵排序、不跳脫非 ASCII 的 JSON 編碼（與 cortex 的 canonical 編碼一致）。
fn canonical_json(v: &Value, out: &mut String) {
    match v {
        Value::Object(m) => {
            let mut keys: Vec<&String> = m.keys().collect();
            keys.sort_unstable();
            out.push('{');
            for (i, k) in keys.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&Value::String((*k).clone()).to_string());
                out.push(':');
                canonical_json(&m[*k], out);
            }
            out.push('}');
        }
        Value::Array(a) => {
            out.push('[');
            for (i, x) in a.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                canonical_json(x, out);
            }
            out.push(']');
        }
        other => out.push_str(&other.to_string()),
    }
}

/// 解析後物件的 canonical sha256 十六進位。
pub fn canonical_json_hash(v: &Value) -> String {
    let mut s = String::new();
    canonical_json(v, &mut s);
    Sha256::digest(s.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn is_hex64(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn str_field<'a>(
    path: &Path,
    obj: &'a Value,
    what: &str,
    key: &str,
) -> Result<&'a str, CortexScanError> {
    match obj.get(key).and_then(Value::as_str) {
        Some(s) => Ok(s),
        None => err(path, format!("{what} 缺少字串欄位 {key}")),
    }
}

fn str_list(
    path: &Path,
    obj: &Value,
    what: &str,
    key: &str,
) -> Result<Vec<String>, CortexScanError> {
    let Some(a) = obj.get(key).and_then(Value::as_array) else {
        return err(path, format!("{what} 缺少 list 欄位 {key}"));
    };
    let mut out = Vec::new();
    for x in a {
        match x.as_str() {
            Some(s) => out.push(s.to_string()),
            None => return err(path, format!("{what} 的 {key} 含非字串元素")),
        }
    }
    Ok(out)
}

struct Run {
    run_id: String,
    work_id: String,
    repo: String,
    status: String,
    source_revision: Option<String>,
    pr_refs: Vec<String>,
    evidence_refs: Vec<String>,
    completion: Option<CompletionClaim>,
}

struct CompletionClaim {
    path: String,
    hash: String,
    revision: String,
    pr_candidate: String,
    merge_revision: String,
}

fn parse_run(path: &Path, w: &Value) -> Result<Run, CortexScanError> {
    if !w.is_object() {
        return err(path, "workflows 含非物件記錄");
    }
    let run_id = str_field(path, w, "workflow", "run_id")?.to_string();
    let what = format!("workflow {run_id}");
    for k in [
        "work_id",
        "repo",
        "claim_key",
        "workspace_root",
        "combo",
        "current_phase",
        "gate_status",
        "created_at",
        "updated_at",
    ] {
        str_field(path, w, &what, k)?;
    }
    if !w.get("steps").is_some_and(Value::is_array) {
        return err(path, format!("{what} 缺少 list 欄位 steps"));
    }
    if !w.get("attempts").is_some_and(Value::is_object) {
        return err(path, format!("{what} 缺少 dict 欄位 attempts"));
    }
    for k in ["issue_refs", "openspec_refs", "facets"] {
        str_list(path, w, &what, k)?;
    }
    let pr_refs = str_list(path, w, &what, "pr_refs")?;
    let evidence_refs = str_list(path, w, &what, "evidence_refs")?;
    let status = match w.get("status") {
        None => "ongoing".to_string(),
        Some(v) => match v.as_str() {
            Some(s) if WORKFLOW_STATUSES.contains(&s) => s.to_string(),
            _ => return err(path, format!("{what} 的 status 不合法")),
        },
    };
    let completion = if status == "done" {
        Some(CompletionClaim {
            path: str_field(path, w, &what, "completion_record_path")?.to_string(),
            hash: str_field(path, w, &what, "completion_record_hash")?.to_string(),
            revision: str_field(path, w, &what, "completion_record_revision")?.to_string(),
            pr_candidate: str_field(path, w, &what, "pr_candidate")?.to_string(),
            merge_revision: str_field(path, w, &what, "merge_revision")?.to_string(),
        })
    } else {
        None
    };
    Ok(Run {
        run_id,
        work_id: str_field(path, w, &what, "work_id")?.to_string(),
        repo: str_field(path, w, &what, "repo")?.to_string(),
        status,
        source_revision: w
            .get("source_revision")
            .and_then(Value::as_str)
            .map(str::to_string),
        pr_refs,
        evidence_refs,
        completion,
    })
}

/// 單一 run 的結案證據判定。
enum RunEvidence {
    Abandon,
    RetireOnly(Vec<String>),
    None,
    Invalid(String),
}

/// 路徑字串（來自 Linux 的 cortex）的 (上層目錄名, 檔名)。
fn split_ref(r: &str) -> Option<(String, String)> {
    let parts: Vec<&str> = r.split(['/', '\\']).filter(|p| !p.is_empty()).collect();
    let n = parts.len();
    if n < 2 {
        return None;
    }
    let name = parts[n - 1];
    if name == ".." || name == "." {
        return None;
    }
    Some((parts[n - 2].to_string(), name.to_string()))
}

fn read_json_object(p: &Path, label: &str) -> Result<Value, String> {
    let bytes = match fs::read(p) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(format!("{label} 不存在"))
        }
        Err(e) => return Err(format!("{label} 無法讀取：{e}")),
    };
    if bytes.is_empty() {
        return Err(format!("{label} 為 0 byte"));
    }
    match serde_json::from_slice::<Value>(&bytes) {
        Ok(v) if v.is_object() => Ok(v),
        Ok(_) => Err(format!("{label} 不是 JSON 物件")),
        Err(_) => Err(format!("{label} 不是合法 JSON")),
    }
}

fn check_binding(v: &Value, run: &Run, label: &str) -> Result<(), String> {
    for (k, want) in [
        ("repo", &run.repo),
        ("work_id", &run.work_id),
        ("run_id", &run.run_id),
    ] {
        if v.get(k).and_then(Value::as_str) != Some(want.as_str()) {
            return Err(format!("{label} 的 {k} 與 run 不符"));
        }
    }
    Ok(())
}

fn check_abandon(root: &Path, name: &str, run: &Run) -> Result<(), String> {
    let p = root.join("evidence").join(ABANDON_DIR).join(name);
    let label = format!("{ABANDON_DIR}/{name}");
    let v = read_json_object(&p, &label)?;
    let obj = v.as_object().expect("已驗證為物件");
    let mut keys: Vec<&str> = obj.keys().map(String::as_str).collect();
    keys.sort_unstable();
    let want = [
        "actor",
        "authority_digest",
        "reason",
        "repo",
        "run_id",
        "schema",
        "work_id",
    ];
    if keys != want {
        return Err(format!("{label} 的鍵集合不符"));
    }
    if obj["schema"].as_str() != Some(ABANDON_SCHEMA) {
        return Err(format!("{label} 的 schema 不符"));
    }
    check_binding(&v, run, &label)?;
    let Some(digest) = obj["authority_digest"].as_str().filter(|d| is_hex64(d)) else {
        return Err(format!("{label} 的 authority_digest 格式不符"));
    };
    if run.source_revision.as_deref() != Some(digest) {
        return Err(format!(
            "{label} 的 authority_digest 與 run 的 source_revision 不符"
        ));
    }
    if name != format!("{}-{}.json", run.run_id, canonical_json_hash(&v)) {
        return Err(format!("{label} 的檔名與 run_id、內容雜湊不符"));
    }
    Ok(())
}

fn check_retire(root: &Path, name: &str, run: &Run) -> Result<String, String> {
    let p = root.join("evidence").join(RETIRE_DIR).join(name);
    let label = format!("{RETIRE_DIR}/{name}");
    let v = read_json_object(&p, &label)?;
    if !v
        .get("schema")
        .and_then(Value::as_str)
        .is_some_and(|s| RETIRE_SCHEMAS.contains(&s))
    {
        return Err(format!("{label} 的 schema 不符"));
    }
    check_binding(&v, run, &label)?;
    Ok(canonical_json_hash(&v))
}

/// 回傳 (結案證據判定, 流程證據筆數)。
fn run_evidence(root: &Path, run: &Run) -> (RunEvidence, usize) {
    let (mut abandon, mut retire, mut flow) = (false, Vec::new(), 0usize);
    let mut invalid: Option<String> = None;
    for r in &run.evidence_refs {
        let Some((dir, name)) = split_ref(r) else {
            flow += 1;
            continue;
        };
        let res = match dir.as_str() {
            ABANDON_DIR => check_abandon(root, &name, run).map(|()| abandon = true),
            RETIRE_DIR => check_retire(root, &name, run).map(|hash| retire.push(hash)),
            _ => {
                flow += 1;
                continue;
            }
        };
        if let Err(e) = res {
            invalid.get_or_insert(e);
        }
    }
    let ev = if abandon {
        RunEvidence::Abandon
    } else if let Some(e) = invalid {
        RunEvidence::Invalid(e)
    } else if !retire.is_empty() {
        RunEvidence::RetireOnly(retire)
    } else {
        RunEvidence::None
    };
    (ev, flow)
}

fn check_completion(root: &Path, run: &Run) -> Result<(), String> {
    let c = run.completion.as_ref().expect("done run 帶 completion");
    let Some((_, name)) = split_ref(&c.path) else {
        return Err("completion_record_path 無法取得檔名".into());
    };
    let label = format!("completion/{name}");
    let v = read_json_object(
        &root.join("evidence").join("completion").join(&name),
        &label,
    )?;
    if !is_hex64(&c.hash) || canonical_json_hash(&v) != c.hash {
        return Err(format!("{label} 的雜湊與 completion_record_hash 不符"));
    }
    if v.get("schema_version").and_then(Value::as_u64) != Some(1) {
        return Err(format!("{label} 的 schema_version 不是 1"));
    }
    let wa = v.get("work_authority");
    let get = |o: Option<&Value>, k: &str| {
        o.and_then(|x| x.get(k))
            .and_then(Value::as_str)
            .map(str::to_string)
    };
    let cand = get(Some(&v), "candidate");
    let mismatch = |field: &str| Err(format!("{label} 與 run 的 {field} 綁定不符"));
    if get(wa, "run_id").as_deref() != Some(run.run_id.as_str()) {
        return mismatch("run_id");
    }
    if get(wa, "merge_commit").as_deref() != Some(c.merge_revision.as_str()) {
        return mismatch("merge_revision");
    }
    if cand.as_deref() != Some(c.pr_candidate.as_str()) {
        return mismatch("pr_candidate");
    }
    if cand.as_deref() != Some(c.revision.as_str()) {
        return mismatch("completion_record_revision");
    }
    Ok(())
}

fn work_record(
    root: &Path,
    runs: &[&Run],
    reason: CortexUndecidedReason,
    basis: String,
    run_ids: Vec<String>,
) -> CortexUndecidedRecord {
    CortexUndecidedRecord {
        root: root.to_path_buf(),
        repo: Some(runs[0].repo.clone()),
        work_id: Some(runs[0].work_id.clone()),
        run_ids,
        slice_id: None,
        owner_identity: None,
        reason,
        basis,
    }
}

enum Projection {
    Done,
    Reject,
    Undecided(CortexUndecidedRecord),
}

fn project_work(
    root: &Path,
    runs: &[&Run],
    rulings: &mut Vec<CortexOwnerRulingRecord>,
    applied: &mut Vec<CortexOwnerRulingRecord>,
) -> Projection {
    let ongoing: Vec<String> = runs
        .iter()
        .filter(|r| r.status == "ongoing")
        .map(|r| r.run_id.clone())
        .collect();
    if !ongoing.is_empty() {
        let basis = format!("{} 個 run 狀態為 ongoing", ongoing.len());
        return Projection::Undecided(work_record(
            root,
            runs,
            CortexUndecidedReason::Ongoing,
            basis,
            ongoing,
        ));
    }
    let last = *runs.last().expect("非空群組");
    let last_ids = vec![last.run_id.clone()];
    let flow_total: usize = runs.iter().map(|r| run_evidence(root, r).1).sum();
    let flow_note = format!("（流程證據 {flow_total} 筆，不參與判定）");
    if last.status == "done" {
        if let Err(e) = check_completion(root, last) {
            return Projection::Undecided(work_record(
                root,
                runs,
                CortexUndecidedReason::CompletionInvalid,
                format!("{e}{flow_note}"),
                last_ids,
            ));
        }
        // 前代：invalid > retire_only > 無證據。
        let mut worst: Option<(u8, CortexUndecidedReason, String, String)> = None;
        for p in &runs[..runs.len() - 1] {
            let cand = match run_evidence(root, p).0 {
                RunEvidence::Abandon => continue,
                RunEvidence::Invalid(e) => {
                    (3, CortexUndecidedReason::PredecessorEvidenceInvalid, e)
                }
                RunEvidence::RetireOnly(_) => (
                    2,
                    CortexUndecidedReason::PredecessorRetireOnly,
                    "前代只有 retire-delivered 證據".into(),
                ),
                RunEvidence::None => (
                    1,
                    CortexUndecidedReason::PredecessorSourceChanged,
                    "前代沒有結案證據".into(),
                ),
            };
            if worst.as_ref().map_or(true, |w| cand.0 > w.0) {
                worst = Some((cand.0, cand.1, cand.2, p.run_id.clone()));
            }
        }
        return match worst {
            None => Projection::Done,
            Some((_, reason, basis, rid)) => {
                let ids = vec![rid, last.run_id.clone()];
                Projection::Undecided(work_record(
                    root,
                    runs,
                    reason,
                    format!("{basis}{flow_note}"),
                    ids,
                ))
            }
        };
    }
    // 最後一個 run 為 superseded。
    let (ev, _) = run_evidence(root, last);
    let (reason, basis) = match ev {
        RunEvidence::Abandon => {
            if runs.iter().any(|r| !r.pr_refs.is_empty()) {
                let ids = runs
                    .iter()
                    .filter(|r| !r.pr_refs.is_empty())
                    .map(|r| r.run_id.clone())
                    .collect();
                return Projection::Undecided(work_record(
                    root,
                    runs,
                    CortexUndecidedReason::AbandonedWithPrRefs,
                    format!("有 run 帶 pr_refs，可能已交付{flow_note}"),
                    ids,
                ));
            }
            return Projection::Reject;
        }
        RunEvidence::RetireOnly(hashes) => {
            if let Some(index) = rulings
                .iter()
                .position(|r| r.run_id == last.run_id && hashes.contains(&r.retire_evidence_sha256))
            {
                applied.push(rulings.remove(index));
                return Projection::Reject;
            }
            (
                CortexUndecidedReason::RetireOnly,
                "只有 retire-delivered 證據，不是完成證據".to_string(),
            )
        }
        RunEvidence::None => (
            CortexUndecidedReason::NoEvidence,
            "沒有結案證據".to_string(),
        ),
        RunEvidence::Invalid(e) => (CortexUndecidedReason::EvidenceInvalid, e),
    };
    Projection::Undecided(work_record(
        root,
        runs,
        reason,
        format!("{basis}{flow_note}"),
        last_ids,
    ))
}

fn completion_names(root: &Path) -> Result<Vec<String>, CortexScanError> {
    let dir = root.join("evidence").join("completion");
    let rd = match fs::read_dir(&dir) {
        Ok(rd) => rd,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return err(&dir, format!("無法讀取目錄：{e}")),
    };
    let mut names = Vec::new();
    for ent in rd {
        match ent {
            Ok(e) => names.push(e.file_name().to_string_lossy().into_owned()),
            Err(e) => return err(&dir, format!("無法讀取目錄項：{e}")),
        }
    }
    Ok(names)
}

/// 掃描一個 authority 根（coordinator 目錄）。
pub fn scan_cortex_root(root: &Path) -> Result<CortexScanView, CortexScanError> {
    scan_cortex_root_with_rulings(root, &[])
}

/// 帶入逐筆 owner 裁決並稽核實際套用的綁定。
pub fn scan_cortex_root_with_rulings(
    root: &Path,
    rulings: &[CortexOwnerRulingRecord],
) -> Result<CortexScanView, CortexScanError> {
    let mut seen = std::collections::HashSet::new();
    for r in rulings {
        if r.run_id.is_empty()
            || r.retire_evidence_sha256.len() != 64
            || !r
                .retire_evidence_sha256
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            || !seen.insert(&r.run_id)
        {
            return err(root, "owner 裁決綁定格式錯誤或 run_id 重複");
        }
    }
    let jp = root.join("jobs.json");
    let bytes = fs::read(&jp).map_err(|e| CortexScanError {
        path: jp.clone(),
        reason: format!("無法讀取：{e}"),
    })?;
    let doc: Value = serde_json::from_slice(&bytes).map_err(|e| CortexScanError {
        path: jp.clone(),
        reason: format!("不是合法 JSON：{e}"),
    })?;
    if !doc.is_object() {
        return err(&jp, "頂層不是 JSON 物件");
    }
    match doc.get("schema_version").and_then(Value::as_u64) {
        Some(2) => {}
        _ => return err(&jp, "schema_version 必須是 2"),
    }
    let list = |k: &str| -> Result<&Vec<Value>, CortexScanError> {
        match doc.get(k).and_then(Value::as_array) {
            Some(a) => Ok(a),
            None => err(&jp, format!("缺少或不是 list 的頂層鍵 {k}")),
        }
    };
    let (jobs, slices, workflows) = (list("jobs")?, list("slices")?, list("workflows")?);
    if !doc.get("legacy_records").is_some_and(Value::is_object) {
        return err(&jp, "缺少或不是 dict 的頂層鍵 legacy_records");
    }
    if doc.get("seq").is_some_and(|s| !s.is_i64() && !s.is_u64()) {
        return err(&jp, "seq 不是整數");
    }
    if doc.get("reclaim_resets").is_some_and(|s| !s.is_array()) {
        return err(&jp, "reclaim_resets 不是 list");
    }

    let mut view = CortexScanView {
        root: root.to_path_buf(),
        done_works: 0,
        done_slices: 0,
        reject_works: 0,
        undecided: Vec::new(),
        active_attempt_job_ids: Vec::new(),
        owner_rulings_applied: Vec::new(),
        owner_rulings_unused: rulings.to_vec(),
    };

    for j in jobs {
        let id = str_field(&jp, j, "job", "job_id")?;
        let st = str_field(&jp, j, &format!("job {id}"), "status")?;
        if !JOB_STATUSES.contains(&st) {
            return err(&jp, format!("job {id} 的 status 不合法"));
        }
        if st == "dispatched" || st == "running" {
            view.active_attempt_job_ids.push(id.to_string());
        }
    }

    let runs = workflows
        .iter()
        .map(|w| parse_run(&jp, w))
        .collect::<Result<Vec<_>, _>>()?;
    let mut groups: Vec<((&str, &str), Vec<&Run>)> = Vec::new();
    for r in &runs {
        let key = (r.repo.as_str(), r.work_id.as_str());
        match groups.iter_mut().find(|(k, _)| *k == key) {
            Some((_, v)) => v.push(r),
            None => groups.push((key, vec![r])),
        }
    }
    for (_, g) in &groups {
        match project_work(
            root,
            g,
            &mut view.owner_rulings_unused,
            &mut view.owner_rulings_applied,
        ) {
            Projection::Done => view.done_works += 1,
            Projection::Reject => view.reject_works += 1,
            Projection::Undecided(u) => view.undecided.push(u),
        }
    }

    view.owner_rulings_applied
        .sort_by(|a, b| a.run_id.cmp(&b.run_id));
    let names = completion_names(root)?;
    for s in slices {
        let sid = str_field(&jp, s, "slice", "slice_id")?;
        let what = format!("slice {sid}");
        let state = str_field(&jp, s, &what, "state")?;
        if !SLICE_STATES.contains(&state) {
            return err(&jp, format!("{what} 的 state 不合法"));
        }
        let candidate = match s.get("candidate") {
            Some(Value::Null) => None,
            Some(Value::String(c)) => Some(c.as_str()),
            _ => return err(&jp, format!("{what} 的 candidate 必須是字串或 null")),
        };
        let owner_identity = s.get("owner_identity").and_then(|o| match o {
            Value::Null => None,
            Value::String(x) => Some(x.clone()),
            other => Some(other.to_string()),
        });
        let mut reason = CortexUndecidedReason::SliceState(state.to_string());
        let mut basis = format!("state={state}");
        if state == "completed" {
            match candidate {
                None => {
                    reason = CortexUndecidedReason::CompletionMissing;
                    basis = "completed 但 candidate 為 null".into();
                }
                Some(c) => {
                    let (pre, suf) = (format!("{sid}-"), format!("-{c}.json"));
                    if names.iter().any(|n| {
                        n.len() >= pre.len() + suf.len() && n.starts_with(&pre) && n.ends_with(&suf)
                    }) {
                        view.done_slices += 1;
                        continue;
                    }
                    reason = CortexUndecidedReason::CompletionMissing;
                    basis = format!("找不到 evidence/completion/{sid}-*-{c}.json");
                }
            }
        }
        view.undecided.push(CortexUndecidedRecord {
            root: root.to_path_buf(),
            repo: None,
            work_id: None,
            run_ids: Vec::new(),
            slice_id: Some(sid.to_string()),
            owner_identity,
            reason,
            basis,
        });
    }
    Ok(view)
}
