//! M5 CLI 子命令 `ops`（規格 §4.14、§6.4）。
//! WP5-7：ops.jsonl 唯讀匯入與稽核判定（報表與 `intervene unclassified` 共用）。
//! WP5-9：ops 鏈簽收（`thala ops receipt`）與簽收比對包裝。

use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::Connection;
use sha2::{Digest as _, Sha256};
use thala_domain::decision::{Decision, DecisionKind};
use thala_domain::ids::ClaimId;
use thala_domain::intervention::{
    candidate_intervention_kinds, classify_operator_action, operator_audit_verdict,
    CommandClassRecord, InterventionActionKind, InterventionKind, OperatorActionClassKind,
    OperatorActionRecord, OperatorAuditVerdict, OpsChainReceipt, WitnessVerdict,
};
use thala_store::connection::{open_checked, StoreError};
use thala_store::facts::{load_active_measurement_freeze, load_decisions, load_ops_chain_receipts};
use thala_store::write::record_ops_chain_receipt;

use crate::cli::CliError;
use crate::config::DaemonConfig;

/// 能力握手的 stdout。不讀設定、不開 store。
pub(crate) const OPS_RECEIPT_CAPABILITY: &str = "ops-receipt/v1";

/// `thala ops` 的參數。
#[derive(Debug, clap::Args)]
pub(crate) struct OpsArgs {
    #[command(subcommand)]
    command: OpsCommand,
}

impl OpsArgs {
    /// `--capabilities` 有設時回傳握手 token。呼叫端必須在讀設定與開 store 之前印出。
    pub(crate) fn capability_token(&self) -> Option<&'static str> {
        match &self.command {
            OpsCommand::Receipt(args) if args.capabilities => Some(OPS_RECEIPT_CAPABILITY),
            OpsCommand::Receipt(_) => None,
        }
    }
}

#[derive(Debug, clap::Subcommand)]
enum OpsCommand {
    /// 容器內簽收 host ops 鏈的一行（由 thala-ctl hook 呼叫，不給人工使用）。
    Receipt(ReceiptArgs),
}

#[derive(Debug, clap::Args)]
struct ReceiptArgs {
    /// 要簽收的 op_id（`THALA_OP_ID`）。
    #[arg(long, value_name = "OP", required_unless_present = "capabilities")]
    op: Option<String>,
    /// 該行的 hash（ops.jsonl 的行 hash）。
    #[arg(long, value_name = "HEAD", required_unless_present = "capabilities")]
    head: Option<String>,
    /// 能力握手：不讀設定、不開 store，stdout 只印 `ops-receipt/v1`。
    #[arg(long)]
    capabilities: bool,
}

/// 執行 `thala ops`。WP5-9：實作 `receipt` 子命令。
pub(crate) fn run(
    args: &OpsArgs,
    config: &DaemonConfig,
    _environment: &BTreeMap<String, String>,
) -> Result<String, CliError> {
    match &args.command {
        OpsCommand::Receipt(args) if args.capabilities => Ok(OPS_RECEIPT_CAPABILITY.to_owned()),
        OpsCommand::Receipt(args) => handle_receipt(args, config),
    }
}

/// 檢查 op_id 格式：非空且為 `<unix_ms>-<seq>`。
fn validate_op_id(op_id: &str) -> Result<(), CliError> {
    let trimmed = op_id.trim();
    if trimmed.is_empty() {
        eprintln!("op_id 不能為空");
        return Err(CliError::Input("op_id 不能為空"));
    }
    let mut parts = trimmed.split('-');
    let unix_ms = parts.next();
    let seq = parts.next();
    let extra = parts.next();
    match (unix_ms, seq, extra) {
        (Some(ms), Some(sq), None)
            if !ms.is_empty()
                && !sq.is_empty()
                && ms.chars().all(|c| c.is_ascii_digit())
                && sq.chars().all(|c| c.is_ascii_digit())
                && ms.parse::<u64>().is_ok()
                && sq.parse::<u64>().is_ok() =>
        {
            Ok(())
        }
        _ => {
            eprintln!("op_id 必須為非空格式 <unix_ms>-<seq>，收到了: {op_id}");
            Err(CliError::Input("op_id 格式必須為 <unix_ms>-<seq>"))
        }
    }
}

/// 檢查 head_hash 格式：非空且為 64 位元 hex sha256 雜湊值。
fn validate_head_hash(head: &str) -> Result<(), CliError> {
    let trimmed = head.trim();
    if trimmed.is_empty() {
        eprintln!("head 不能為空");
        return Err(CliError::Input("head 不能為空"));
    }
    if trimmed.len() != 64 || !trimmed.chars().all(|c| c.is_ascii_hexdigit()) {
        eprintln!("head 必須為 64 位元 hex sha256 雜湊值：{head}");
        return Err(CliError::Input("head 必須為 64 位元 sha256 雜湊值"));
    }
    Ok(())
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or_default()
}

/// §6.4 第 6 點、§4.14：容器內簽收 host ops 鏈的一行（由 thala-ctl hook 呼叫）。
/// op_id 已簽收且 head 相同 → 冪等成功；head 不同 → REFUSED（退出碼 3）。
fn handle_receipt(args: &ReceiptArgs, config: &DaemonConfig) -> Result<String, CliError> {
    if args.capabilities {
        return Ok(OPS_RECEIPT_CAPABILITY.to_owned());
    }
    let op = args.op.as_deref().unwrap_or("");
    let head = args.head.as_deref().unwrap_or("");
    validate_op_id(op)?;
    validate_head_hash(head)?;

    let connection = open_checked(
        Path::new(&config.paths.state_db),
        &crate::cli::current_schema_range(),
        true,
    )
    .map_err(|_| CliError::Store)?;

    let now = unix_now();
    match record_ops_chain_receipt(&connection, op, head, now) {
        Ok(receipt) => Ok(format!(
            "已簽收營運鏈 op_id {}（head={}，seq={}）",
            receipt.op_id, receipt.head_hash, receipt.received_seq.0
        )),
        Err(StoreError::InvalidData(message)) if message.starts_with("REFUSED") => {
            eprintln!("{message}");
            Err(CliError::Rejected("ops receipt 簽收被拒（REFUSED）"))
        }
        Err(error) => {
            eprintln!("寫入 ops 簽收失敗：{error}");
            Err(CliError::Store)
        }
    }
}

/// ops.jsonl 唯讀匯入失敗的原因；內容或鏈不符回 `ChainBroken`，其餘回 `Missing`（fail-closed）。
#[derive(Debug)]
pub(crate) enum OpsLoadError {
    /// 檔案不存在。
    Missing,
    /// 存在但無法開啟或讀取。
    Unreadable,
    /// 某行不是合法的 `OperatorActionRecord`（含未知欄位）；空行也視為格式錯。
    Malformed,
    /// 行內容 hash、genesis 或相鄰鏈不符。
    ChainBroken { at_op_id: String },
}

/// 與 ops-log.sh 相同：sha256(prev_hash + "\n" + 排序、無空白、不含 hash 的 JSON)。
/// Python json.dumps 預設 ensure_ascii=true，DEL 與非 ASCII 字元以小寫 UTF-16 跳脫。
/// `preflight_digest` 只在有值時入 payload（hook 同樣只在凍結安裝列寫該鍵；WP4 review7 #4），舊列的 hash 不變。
fn ops_action_hash(action: &OperatorActionRecord) -> Result<String, serde_json::Error> {
    let mut payload = serde_json::json!({
        "at_unix_ms": action.at_unix_ms,
        "claim": action.claim,
        "command": action.command,
        "declared_purpose": action.declared_purpose,
        "flag_names": action.flag_names,
        "mutating": action.mutating,
        "op_id": action.op_id,
        "prev_hash": action.prev_hash,
    });
    if let (Some(digest), Some(fields)) = (&action.preflight_digest, payload.as_object_mut()) {
        fields.insert("preflight_digest".to_owned(), digest.as_str().into());
    }
    let json = serde_json::to_string(&payload)?;
    let mut hash = Sha256::new();
    hash.update(action.prev_hash.as_bytes());
    hash.update(b"\n");
    // ASCII 連續區段直接交給同一個 SHA-256，只有 DEL 及非 ASCII 需要逐字轉義。
    let mut start = 0;
    for (index, character) in json.char_indices() {
        if character >= '\u{7f}' {
            hash.update(&json.as_bytes()[start..index]);
            for unit in character.encode_utf16(&mut [0; 2]) {
                hash.update(format!("\\u{unit:04x}").as_bytes());
            }
            start = index + character.len_utf8();
        }
    }
    hash.update(&json.as_bytes()[start..]);
    Ok(format!("{:x}", hash.finalize()))
}

/// 唯讀讀取 ops.jsonl（§6.4 第 5～6 點）：驗證每行內容 hash、genesis 與相鄰鏈後才供分類。
pub(crate) fn load_ops_actions(path: &Path) -> Result<Vec<OperatorActionRecord>, OpsLoadError> {
    let file = std::fs::File::open(path).map_err(|error| match error.kind() {
        std::io::ErrorKind::NotFound => OpsLoadError::Missing,
        _ => OpsLoadError::Unreadable,
    })?;
    read_ops_actions(BufReader::new(file))
}

/// host 以 stdin 交付時使用相同的 JSON 與 hash 鏈驗證，不物化成容器檔案。
pub(crate) fn read_ops_actions(
    reader: impl BufRead,
) -> Result<Vec<OperatorActionRecord>, OpsLoadError> {
    let mut records = Vec::new();
    let mut previous = "0".repeat(64);
    for line in reader.lines() {
        let line = line.map_err(|_| OpsLoadError::Unreadable)?;
        let record: OperatorActionRecord =
            serde_json::from_str(&line).map_err(|_| OpsLoadError::Malformed)?;
        let computed = ops_action_hash(&record).map_err(|_| OpsLoadError::Malformed)?;
        if record.prev_hash != previous || record.hash != computed {
            return Err(OpsLoadError::ChainBroken {
                at_op_id: record.op_id,
            });
        }
        previous = computed;
        records.push(record);
    }
    Ok(records)
}

/// 唯讀載入 op_id → decision 種類（§6.4 第 3 點）。
///
/// 暫行實作（spec gap，待 WP3 追補 facts API）：thala-store 尚無「依 `decision_clock.op_id` 查 decision」的
/// facts 函式。此處以唯讀 SELECT 取得 (op_id, decision_id, claim_id)，再以既有 `facts::load_decisions`
/// 還原完整 `DecisionKind`（只由 `decisions.kind` 的 tag 無法重建 payload）。同一 op_id 對到多筆 decision，
/// 或 claim 缺失，一律不納入（fail-closed：之後不會被自動歸為不計入）。
pub(crate) fn load_decision_kinds_by_op_id(
    connection: &Connection,
) -> Result<BTreeMap<String, DecisionKind>, StoreError> {
    let mut statement = connection.prepare(
        "SELECT k.op_id, d.decision_id, d.claim_id
         FROM decision_clock k JOIN decisions d USING(decision_id)
         WHERE k.op_id IS NOT NULL
         ORDER BY k.op_id, d.decision_id",
    )?;
    let rows = statement.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, Option<String>>(2)?,
        ))
    })?;
    let mut candidates: BTreeMap<String, Vec<(String, Option<String>)>> = BTreeMap::new();
    for row in rows {
        let (op_id, decision_id, claim_id) = row?;
        candidates
            .entry(op_id)
            .or_default()
            .push((decision_id, claim_id));
    }

    let mut claims: BTreeMap<String, Vec<Decision>> = BTreeMap::new();
    let mut kinds = BTreeMap::new();
    for (op_id, entries) in candidates {
        let (decision_id, claim_id) = match entries.as_slice() {
            [(decision_id, Some(claim_id))] => (decision_id, claim_id),
            _ => continue,
        };
        if !claims.contains_key(claim_id) {
            let decisions = load_decisions(connection, &ClaimId::from(claim_id.clone()))?;
            claims.insert(claim_id.clone(), decisions);
        }
        let Some(decisions) = claims.get(claim_id) else {
            continue;
        };
        if let Some(decision) = decisions
            .iter()
            .find(|decision| decision.id.as_ref() == decision_id.as_str())
        {
            kinds.insert(op_id, decision.kind.clone());
        }
    }
    Ok(kinds)
}

/// A-03 後備對應的時間窗（秒）：op 時刻起算，Core 處理回答並寫 decision 的容許延遲。
const DECISION_FALLBACK_WINDOW_SECS: u64 = 60;

/// 直接對應（`decision_clock.op_id`）之外的後備對應（M5 出關 A-03）。
///
/// `exec decide` 只寫 answer_requests，decision 由 Core 行程寫入，`decision_clock.op_id` 為 NULL。
/// 對沒有直接對到的 `exec decide` op，若帶 `--claim C`，找 claim C 上 `origin = main_agent_cli`、
/// 無 op_id、`decided_unix` 落在 op 時刻之後 `DECISION_FALLBACK_WINDOW_SECS` 內的 decision；
/// 唯一才採用。同一 decision 被多個 op 競爭、或候選不唯一時一律不採用（維持未分類，fail-closed）。
pub(crate) fn load_decision_kinds_for_actions(
    connection: &Connection,
    actions: &[OperatorActionRecord],
) -> Result<BTreeMap<String, DecisionKind>, StoreError> {
    let mut kinds = load_decision_kinds_by_op_id(connection)?;
    let mut statement = connection.prepare(
        "SELECT d.decision_id FROM decisions d JOIN decision_clock k USING(decision_id)
         WHERE d.claim_id = ?1 AND d.origin = 'main_agent_cli' AND k.op_id IS NULL
           AND k.decided_unix >= ?2 AND k.decided_unix <= ?3
         ORDER BY d.decision_id",
    )?;
    let mut matched: Vec<(String, ClaimId, String)> = Vec::new();
    for action in actions.iter().filter(|action| {
        action.mutating && action.command == "exec decide" && !kinds.contains_key(&action.op_id)
    }) {
        let Some(claim) = action.claim.as_ref() else {
            continue;
        };
        let at = action.at_unix_ms / 1_000;
        let ids = statement
            .query_map(
                rusqlite::params![
                    claim,
                    i64::try_from(at).unwrap_or(i64::MAX),
                    i64::try_from(at.saturating_add(DECISION_FALLBACK_WINDOW_SECS))
                        .unwrap_or(i64::MAX)
                ],
                |row| row.get::<_, String>(0),
            )?
            .collect::<Result<Vec<_>, _>>()?;
        if let [decision_id] = ids.as_slice() {
            matched.push((
                action.op_id.clone(),
                ClaimId::from(claim.clone()),
                decision_id.clone(),
            ));
        }
    }
    for (op_id, claim, decision_id) in &matched {
        if matched
            .iter()
            .filter(|(_, _, other)| other == decision_id)
            .count()
            != 1
        {
            continue;
        }
        if let Some(decision) = load_decisions(connection, claim)?
            .into_iter()
            .find(|decision| decision.id.as_ref() == decision_id.as_str())
        {
            kinds.insert(op_id.clone(), decision.kind);
        }
    }
    Ok(kinds)
}

/// idle 營運動作的原因碼（r41，§14.3e 裁決 (c)）；逐筆列在 ops 稽核輸出。
pub(crate) const IDLE_NO_ACTIVE_COHORT_CLAIM: &str = "idle_no_active_cohort_claim";

/// 稽核窗（r41，§14.3e 裁決 (b)(c)）：只在 active 凍結存在時建立。
pub(crate) struct AuditWindow {
    /// active 凍結的 installed_unix；事件時刻早於此者不需分類（凍結前的 up／sync-creds／build）。
    pub(crate) start_unix: u64,
    /// 窗內事件秒數 → 該秒當下是否有未結案的 active claim（與 `active_claim_exists_at` 同一判定）。
    /// 缺值一律視為有 active claim（fail-closed，不得判為 idle）。
    pub(crate) active_claim_at: BTreeMap<u64, bool>,
}

/// 窗內被判為 idle、不需人工歸類的營運動作（逐筆列出）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct IdleOp {
    pub(crate) op_id: String,
    pub(crate) reason: &'static str,
}

/// 稽核結果：`verdict` 為定稿判定；`not_counted_ops` 為自動不計入者；`idle_ops` 為窗內排除者。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OpsAudit {
    pub(crate) verdict: OperatorAuditVerdict,
    pub(crate) not_counted_ops: BTreeSet<String>,
    pub(crate) idle_ops: Vec<IdleOp>,
}

/// idle 判定（r41，§14.3e 裁決 (c)）：窗內、事件當下無未結案 active claim、候選不含 BreakGlass、動作不含 Direct*。
pub(crate) fn idle_eligible(
    no_active_claim: bool,
    candidates: &BTreeSet<InterventionKind>,
    actions: &BTreeSet<InterventionActionKind>,
) -> bool {
    let direct = actions.iter().any(|action| {
        matches!(
            action,
            InterventionActionKind::DirectDb
                | InterventionActionKind::DirectState
                | InterventionActionKind::DirectWorkspace
        )
    });
    no_active_claim && !candidates.contains(&InterventionKind::BreakGlass) && !direct
}

/// 未結案的 active claim 判定（§6.4 第 5 點；r41 共用）：事件秒 `occurred` 當下，屬 active 凍結的
/// trial 分支 cohort（已提交、未結案），或開放中的 lane（凍結 digest 相符、opened ≤ t < closed）的 claim。
/// cohort 歸屬取提交時的第一版授權，之後的授權版本不改寫歷史判定。
/// `claim` 為 Some 時只看該 claim（歸屬驗證），None 時看任何 claim（稽核窗）。
/// 結案秒等於 `occurred` 視為仍 active（審查 #2：cancel 的結案寫在 hook 記錄之後，同秒）。
pub(crate) fn active_claim_exists_at(
    connection: &Connection,
    claim: Option<&ClaimId>,
    occurred: u64,
) -> Result<bool, StoreError> {
    let sql = "SELECT EXISTS (
           SELECT 1 FROM claims c
           JOIN claim_clock k USING(claim_id)
           JOIN authorization a ON a.claim_id = c.claim_id
             AND a.version = (SELECT min(version) FROM authorization WHERE claim_id = c.claim_id)
           JOIN measurement_freezes f ON f.active = 1
             AND json_extract(a.content_json, '$.measurement_freeze') = f.freeze_digest
           LEFT JOIN claim_lanes cl ON cl.claim_id = c.claim_id
           LEFT JOIN measurement_lanes l ON l.lane_id = cl.lane_id
           WHERE (?2 IS NULL OR c.claim_id = ?2) AND k.submitted_unix <= ?1
             AND k.submitted_unix >= f.installed_unix AND c.repo = f.target_repo
             AND (c.closure_kind IS NULL OR c.closure_unix >= ?1)
             AND ((cl.lane_id IS NULL AND c.issue_ref IS NOT NULL AND c.target_branch = f.trial_branch)
               OR (l.freeze_digest = f.freeze_digest AND l.opened_unix <= ?1
                 AND (l.closed_unix IS NULL OR l.closed_unix > ?1)
                 AND c.target_branch = CASE l.kind WHEN 'fault_injection' THEN f.inject_branch ELSE f.trial_branch END))
         )";
    let claim_text = claim.map(|claim| claim.as_ref().to_owned());
    Ok(
        connection.query_row(sql, rusqlite::params![occurred, claim_text], |row| {
            row.get::<_, bool>(0)
        })?,
    )
}

/// 唯讀建立稽核窗（r41）：無 active 凍結時回 `None`（維持全檔判定）。
fn load_audit_window(
    connection: &Connection,
    actions: &[OperatorActionRecord],
) -> Result<Option<AuditWindow>, StoreError> {
    let Some((_, start_unix)) = load_active_measurement_freeze(connection)? else {
        return Ok(None);
    };
    let mut active_claim_at = BTreeMap::new();
    for action in actions.iter().filter(|action| action.mutating) {
        let occurred = action.at_unix_ms / 1_000;
        if occurred >= start_unix && !active_claim_at.contains_key(&occurred) {
            active_claim_at.insert(
                occurred,
                active_claim_exists_at(connection, None, occurred)?,
            );
        }
    }
    Ok(Some(AuditWindow {
        start_unix,
        active_claim_at,
    }))
}

/// 稽核純函式（§6.4 第 4～5 點）：自動分類 → 判定。
///
/// `not_counted_ops` 只含「變更型且被自動判為不計入」的 op_id（submit；decide 且 op_id 對到最終核准；
/// hook 固定 declared_purpose）；人工簽註的不計入不在此列。唯讀命令不是介入，不列入。
/// `window` 為 `None` 時不做窗內排除（呼叫端無 store 時）；有窗時：窗前的行與窗內 idle 的行不需分類（r41）。
/// 鏈驗證涵蓋整份 actions，與窗無關。
pub(crate) fn ops_audit(
    actions: &[OperatorActionRecord],
    classified_op_ids: &BTreeSet<String>,
    decision_kinds: &BTreeMap<String, DecisionKind>,
    command_map: &[CommandClassRecord],
    window: Option<&AuditWindow>,
) -> OpsAudit {
    let mut classified = classified_op_ids.clone();
    let mut not_counted_ops = BTreeSet::new();
    let mut idle_ops = Vec::new();
    for action in actions.iter().filter(|action| action.mutating) {
        let decision_kind = decision_kinds.get(&action.op_id).cloned();
        match classify_operator_action(action, command_map, decision_kind) {
            OperatorActionClassKind::NotCounted => {
                classified.insert(action.op_id.clone());
                not_counted_ops.insert(action.op_id.clone());
            }
            OperatorActionClassKind::Counted => {
                classified.insert(action.op_id.clone());
            }
            OperatorActionClassKind::Unclassified => {
                let Some(window) = window else {
                    continue;
                };
                if classified.contains(&action.op_id) {
                    continue;
                }
                let occurred = action.at_unix_ms / 1_000;
                if occurred < window.start_unix {
                    classified.insert(action.op_id.clone());
                    continue;
                }
                // 映射候選不含 BreakGlass、動作不含 Direct*；ops 列的 OperatorActionRecord 不攜帶 actions 欄位，
                // 故此處以空集合判定（spec gap，見回覆）。
                let no_active_claim = !window
                    .active_claim_at
                    .get(&occurred)
                    .copied()
                    .unwrap_or(true);
                let candidates = candidate_intervention_kinds(action, command_map);
                if idle_eligible(no_active_claim, &candidates, &BTreeSet::new()) {
                    classified.insert(action.op_id.clone());
                    idle_ops.push(IdleOp {
                        op_id: action.op_id.clone(),
                        reason: IDLE_NO_ACTIVE_COHORT_CLAIM,
                    });
                }
            }
        }
    }
    OpsAudit {
        verdict: operator_audit_verdict(actions, &classified),
        not_counted_ops,
        idle_ops,
    }
}

/// 簽收一致性稽核結果（M5 出關 A-02，owner R60）：窗內判定與窗外揭露分開。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReceiptAuditView {
    /// 稽核窗內對不到 ops 紀錄（或 hash 不同）的簽收。
    pub mismatches: Vec<WitnessVerdict>,
    /// `received_unix` 早於稽核窗起點的簽收筆數：不判 mismatch，但必須在報表揭露，不得靜默丟棄。
    pub outside_window: usize,
}

/// r2（§6.4 第 6 點）：重算 actions 的內容 hash 後比對已簽收 receipts。供 WP6 使用。
/// 不分時間窗（無生效凍結時的語意）。
pub fn receipt_verdicts(
    actions: &[OperatorActionRecord],
    receipts: &[OpsChainReceipt],
) -> Vec<WitnessVerdict> {
    receipt_verdicts_in_window(actions, receipts, None).mismatches
}

/// 只稽核 `received_unix >= window_start_unix` 的簽收；窗前簽收只計數（§6.4 第 6 點，R60）。
/// `window_start_unix` 為 `None` 時全部都在窗內。
pub fn receipt_verdicts_in_window(
    actions: &[OperatorActionRecord],
    receipts: &[OpsChainReceipt],
    window_start_unix: Option<u64>,
) -> ReceiptAuditView {
    let mut outside_window = 0;
    let mut mismatches = Vec::new();
    let mut index = None;
    for receipt in receipts {
        if window_start_unix.is_some_and(|start| receipt.received_unix < start) {
            outside_window += 1;
            continue;
        }
        let matches = |action: &OperatorActionRecord| {
            action.hash == receipt.head_hash
                && ops_action_hash(action).is_ok_and(|hash| hash == receipt.head_hash)
        };
        // 只為大量重複查找排序。相同編號的每筆都可能符合，仍核對內容及簽收的摘要。
        let matched = if actions.len() <= 16 || receipts.len() <= 1 {
            actions
                .iter()
                .any(|action| action.op_id == receipt.op_id && matches(action))
        } else {
            let by_id = index.get_or_insert_with(|| {
                let mut rows = actions.iter().collect::<Vec<_>>();
                rows.sort_unstable_by(|a, b| a.op_id.cmp(&b.op_id));
                rows
            });
            let start = by_id.partition_point(|action| action.op_id < receipt.op_id);
            by_id[start..]
                .iter()
                .copied()
                .take_while(|action| action.op_id == receipt.op_id)
                .any(matches)
        };
        if !matched {
            mismatches.push(WitnessVerdict::OpsReceiptMismatch {
                op_id: receipt.op_id.clone(),
            });
        }
    }
    ReceiptAuditView {
        mismatches,
        outside_window,
    }
}

/// 唯讀載入已簽收 receipts，以生效凍結的安裝時刻為窗起點（與營運稽核同一起點；無生效凍結則不分窗）。
pub fn audit_ops_receipts_scoped(
    actions: &[OperatorActionRecord],
    connection: &Connection,
) -> Result<ReceiptAuditView, StoreError> {
    let receipts = load_ops_chain_receipts(connection)?;
    let start = load_active_measurement_freeze(connection)?.map(|(_, installed)| installed);
    Ok(receipt_verdicts_in_window(actions, &receipts, start))
}

/// 唯讀載入已簽收 receipts 並比對 actions（只回窗內 mismatch；窗外筆數見 `audit_ops_receipts_scoped`）。
pub fn audit_ops_receipts(
    actions: &[OperatorActionRecord],
    connection: &Connection,
) -> Result<Vec<WitnessVerdict>, StoreError> {
    Ok(audit_ops_receipts_scoped(actions, connection)?.mismatches)
}

/// 無 store 的檔案入口（不做稽核窗）：讀 ops.jsonl（唯讀）後稽核。
/// 檔案不存在、不可讀、格式錯或空檔 → `Missing`（fail-closed，不得當 Clean）。
pub fn audit_ops_file(
    path: &Path,
    classified_op_ids: &BTreeSet<String>,
    decision_kinds: &BTreeMap<String, DecisionKind>,
    command_map: &[CommandClassRecord],
) -> (OperatorAuditVerdict, BTreeSet<String>) {
    match load_ops_actions(path) {
        Ok(actions) => {
            let audit = ops_audit(
                &actions,
                classified_op_ids,
                decision_kinds,
                command_map,
                None,
            );
            (audit.verdict, audit.not_counted_ops)
        }
        Err(OpsLoadError::ChainBroken { at_op_id }) => (
            OperatorAuditVerdict::ChainBroken { at_op_id },
            BTreeSet::new(),
        ),
        Err(_) => (OperatorAuditVerdict::Missing, BTreeSet::new()),
    }
}

/// 有 store 的稽核（r41）：decision 種類與稽核窗由 store 的唯讀連線載入（§6.4 第 3 點；§14.3e (b)(c)）。
/// store 讀取失敗回 `Err`，不以 `Missing` 掩蓋。`actions` 須已通過鏈驗證或由呼叫端自行處理鏈斷。
pub(crate) fn audit_actions_with_store(
    actions: &[OperatorActionRecord],
    connection: &Connection,
    classified_op_ids: &BTreeSet<String>,
    command_map: &[CommandClassRecord],
) -> Result<OpsAudit, StoreError> {
    let decision_kinds = load_decision_kinds_for_actions(connection, actions)?;
    let window = load_audit_window(connection, actions)?;
    Ok(ops_audit(
        actions,
        classified_op_ids,
        &decision_kinds,
        command_map,
        window.as_ref(),
    ))
}

/// 同 `audit_ops_file`，但 decision 種類與稽核窗由 store 的唯讀連線載入。store 讀取失敗回 `Err`，不以 `Missing` 掩蓋。
pub fn audit_ops_log(
    path: &Path,
    connection: &Connection,
    classified_op_ids: &BTreeSet<String>,
    command_map: &[CommandClassRecord],
) -> Result<(OperatorAuditVerdict, BTreeSet<String>), StoreError> {
    match load_ops_actions(path) {
        Ok(actions) => {
            let audit =
                audit_actions_with_store(&actions, connection, classified_op_ids, command_map)?;
            Ok((audit.verdict, audit.not_counted_ops))
        }
        Err(OpsLoadError::ChainBroken { at_op_id }) => Ok((
            OperatorAuditVerdict::ChainBroken { at_op_id },
            BTreeSet::new(),
        )),
        Err(_) => Ok((OperatorAuditVerdict::Missing, BTreeSet::new())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_op_id_accepts_valid_formats() {
        assert!(validate_op_id("1700000000000-1").is_ok());
        assert!(validate_op_id("0-0").is_ok());
        assert!(validate_op_id("123456789-999").is_ok());
    }

    #[test]
    fn validate_op_id_rejects_invalid_formats() {
        assert!(validate_op_id("").is_err());
        assert!(validate_op_id("   ").is_err());
        assert!(validate_op_id("op-1").is_err());
        assert!(validate_op_id("1700000000000").is_err());
        assert!(validate_op_id("1700000000000-").is_err());
        assert!(validate_op_id("-1").is_err());
        assert!(validate_op_id("1700000000000-1-extra").is_err());
        assert!(validate_op_id("abc-1").is_err());
        assert!(validate_op_id("1-def").is_err());
    }

    #[test]
    fn validate_head_hash_checks() {
        assert!(validate_head_hash("").is_err());
        assert!(validate_head_hash("short").is_err());
        let valid_64 = "a".repeat(64);
        assert!(validate_head_hash(&valid_64).is_ok());
        let non_hex = format!("{}g", "a".repeat(63));
        assert!(validate_head_hash(&non_hex).is_err());
    }

    /// r41（整包審查 #1）：idle 判定只在「無未結案 active claim、候選不含 BreakGlass、動作不含 Direct*」同時成立時排除。
    #[test]
    fn m5_aud2_idle_rule_keeps_break_glass_and_direct_actions_unclassified() {
        let retry = BTreeSet::from([InterventionKind::ManualRetry]);
        let retry_or_break_glass =
            BTreeSet::from([InterventionKind::ManualRetry, InterventionKind::BreakGlass]);
        let no_actions = BTreeSet::new();
        assert!(idle_eligible(true, &retry, &no_actions));
        assert!(
            !idle_eligible(false, &retry, &no_actions),
            "事件當下有 active claim 不是 idle"
        );
        assert!(
            !idle_eligible(true, &retry_or_break_glass, &no_actions),
            "候選含 BreakGlass 不是 idle"
        );
        for direct in [
            InterventionActionKind::DirectDb,
            InterventionActionKind::DirectState,
            InterventionActionKind::DirectWorkspace,
        ] {
            let actions = BTreeSet::from([direct]);
            assert!(
                !idle_eligible(true, &retry, &actions),
                "actions 含 Direct* 仍須分類：{direct:?}"
            );
        }
    }

    #[test]
    fn receipt_verdicts_detects_mismatch() {
        // 依 hook 的 Python json.dumps(sort_keys=True, separators=(',', ':')) 產生的固定值。
        let first_hash = "e29f683f4b9e667bb2e503611408c72bae37de42621e53886614bebab4b254bb";
        let second_hash = "3414220e5c2c23b9a94bcebaf6fd0135937d079163a3e919fa507d0865f5c91d";
        let actions = vec![
            OperatorActionRecord {
                op_id: "1700000000000-1".to_owned(),
                at_unix_ms: 1_700_000_000_000,
                command: "exec submit".to_owned(),
                flag_names: Vec::new(),
                mutating: true,
                claim: None,
                declared_purpose: None,
                preflight_digest: None,
                prev_hash: "0".repeat(64),
                hash: first_hash.to_owned(),
            },
            OperatorActionRecord {
                op_id: "1700000000000-2".to_owned(),
                at_unix_ms: 1_700_000_001_000,
                command: "exec decide".to_owned(),
                flag_names: Vec::new(),
                mutating: true,
                claim: None,
                declared_purpose: None,
                preflight_digest: None,
                prev_hash: first_hash.to_owned(),
                hash: second_hash.to_owned(),
            },
        ];
        let matching_receipts = vec![
            OpsChainReceipt {
                op_id: "1700000000000-1".to_owned(),
                head_hash: first_hash.to_owned(),
                received_unix: 1_700_000_000,
                received_seq: thala_domain::ids::Seq(1),
            },
            OpsChainReceipt {
                op_id: "1700000000000-2".to_owned(),
                head_hash: second_hash.to_owned(),
                received_unix: 1_700_000_001,
                received_seq: thala_domain::ids::Seq(2),
            },
        ];
        assert!(receipt_verdicts(&actions, &matching_receipts).is_empty());

        let mismatched_receipts = vec![OpsChainReceipt {
            op_id: "1700000000000-2".to_owned(),
            head_hash: "c".repeat(64),
            received_unix: 1_700_000_001,
            received_seq: thala_domain::ids::Seq(2),
        }];
        assert_eq!(
            receipt_verdicts(&actions, &mismatched_receipts),
            vec![WitnessVerdict::OpsReceiptMismatch {
                op_id: "1700000000000-2".to_owned(),
            }]
        );
    }
    // ---- M5 出關 A-02／A-03 ----

    fn exit_action(
        op_id: &str,
        at_unix_ms: u64,
        command: &str,
        claim: Option<&str>,
    ) -> OperatorActionRecord {
        OperatorActionRecord {
            op_id: op_id.to_owned(),
            at_unix_ms,
            command: command.to_owned(),
            flag_names: Vec::new(),
            mutating: true,
            claim: claim.map(str::to_owned),
            declared_purpose: None,
            preflight_digest: None,
            prev_hash: "0".repeat(64),
            hash: "0".repeat(64),
        }
    }

    /// 正式資料的形狀：Core 寫 decision（origin=main_agent_cli），`decision_clock.op_id` 為 NULL。
    fn insert_core_decision(
        connection: &Connection,
        decision_id: &str,
        claim: &str,
        decided_unix: i64,
        op_id: Option<&str>,
    ) {
        use thala_domain::decision::FinalApproval;
        use thala_domain::ids::{CandidateId, WorkDiffId};
        connection
            .execute_batch("PRAGMA foreign_keys = OFF")
            .unwrap();
        let kind = DecisionKind::FinalApproval(FinalApproval {
            work_diff: WorkDiffId::from("diff-1"),
            spec_version: 1,
            source_candidate: CandidateId::from("candidate-1"),
            ship_candidate_id: None,
        });
        connection
            .execute(
                "INSERT INTO decisions(decision_id, claim_id, kind, content_json, source_candidate_id, created_seq, origin)
                 VALUES (?1, ?2, 'final_approval', ?3, 'candidate-1', ?4, 'main_agent_cli')",
                rusqlite::params![
                    decision_id,
                    claim,
                    serde_json::to_string(&kind).unwrap(),
                    decided_unix
                ],
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO decision_clock(decision_id, decided_unix, op_id) VALUES (?1, ?2, ?3)",
                rusqlite::params![decision_id, decided_unix, op_id],
            )
            .unwrap();
    }

    fn decide_command_map() -> Vec<CommandClassRecord> {
        vec![CommandClassRecord {
            command: "exec decide".to_owned(),
            flag_names: Vec::new(),
            kinds: BTreeSet::from([InterventionKind::FinalApproval]),
        }]
    }

    /// A-03：最終核准的 decision 沒有 op_id 時，以 claim＋origin＋時間窗後備對應，並被判為不計入。
    #[test]
    fn m5_exit_a03_final_approval_without_op_id_maps_by_claim_and_time() {
        let connection = thala_store::connection::open_fixture_in_memory().unwrap();
        insert_core_decision(&connection, "answer-1", "claim-a", 1_000, None);
        let actions = vec![exit_action(
            "999500-0",
            999_500,
            "exec decide",
            Some("claim-a"),
        )];
        assert!(load_decision_kinds_by_op_id(&connection)
            .unwrap()
            .is_empty());
        let kinds = load_decision_kinds_for_actions(&connection, &actions).unwrap();
        assert!(matches!(
            kinds.get("999500-0"),
            Some(DecisionKind::FinalApproval(_))
        ));
        let audit = ops_audit(
            &actions,
            &BTreeSet::new(),
            &kinds,
            &decide_command_map(),
            None,
        );
        assert!(audit.not_counted_ops.contains("999500-0"));
    }

    /// A-03：窗外、別的 claim、不唯一、已有直接 op_id、多個 op 競爭同一 decision，一律維持未分類。
    #[test]
    fn m5_exit_a03_ambiguous_or_unrelated_decisions_stay_unclassified() {
        // 候選不唯一（同 claim 窗內兩筆）。
        let connection = thala_store::connection::open_fixture_in_memory().unwrap();
        insert_core_decision(&connection, "answer-1", "claim-a", 1_000, None);
        insert_core_decision(&connection, "answer-2", "claim-a", 1_005, None);
        let actions = vec![exit_action(
            "999500-0",
            999_500,
            "exec decide",
            Some("claim-a"),
        )];
        assert!(load_decision_kinds_for_actions(&connection, &actions)
            .unwrap()
            .is_empty());

        // 時間窗外（早於 op、晚於窗）、別的 claim。
        let connection = thala_store::connection::open_fixture_in_memory().unwrap();
        insert_core_decision(&connection, "early", "claim-a", 900, None);
        insert_core_decision(&connection, "late", "claim-a", 1_100, None);
        insert_core_decision(&connection, "other", "claim-b", 1_000, None);
        assert!(load_decision_kinds_for_actions(&connection, &actions)
            .unwrap()
            .is_empty());

        // decision 已有自己的 op_id：不屬於此 op。
        let connection = thala_store::connection::open_fixture_in_memory().unwrap();
        insert_core_decision(&connection, "owned", "claim-a", 1_000, Some("other-op"));
        let kinds = load_decision_kinds_for_actions(&connection, &actions).unwrap();
        assert!(!kinds.contains_key("999500-0"));

        // 兩個 op 競爭同一筆 decision：都不採用。
        let connection = thala_store::connection::open_fixture_in_memory().unwrap();
        insert_core_decision(&connection, "answer-1", "claim-a", 1_000, None);
        let two = vec![
            exit_action("999500-0", 999_500, "exec decide", Some("claim-a")),
            exit_action("999600-0", 999_600, "exec decide", Some("claim-a")),
        ];
        assert!(load_decision_kinds_for_actions(&connection, &two)
            .unwrap()
            .is_empty());

        // 沒有 --claim 的 op、非 decide 的 op：不後備對應。
        let connection = thala_store::connection::open_fixture_in_memory().unwrap();
        insert_core_decision(&connection, "answer-1", "claim-a", 1_000, None);
        let others = vec![
            exit_action("999500-0", 999_500, "exec decide", None),
            exit_action("999600-0", 999_600, "exec cancel", Some("claim-a")),
        ];
        assert!(load_decision_kinds_for_actions(&connection, &others)
            .unwrap()
            .is_empty());
    }

    fn exit_receipt(op_id: &str, head_hash: &str, received_unix: u64) -> OpsChainReceipt {
        OpsChainReceipt {
            op_id: op_id.to_owned(),
            head_hash: head_hash.to_owned(),
            received_unix,
            received_seq: thala_domain::ids::Seq(received_unix),
        }
    }

    #[test]
    fn receipt_matches_any_valid_action_with_the_same_id_and_preserves_window_order() {
        // 由 hook 的 json.dumps 產生，含 DEL、UTF-16 代理對與 JSON 跳脫。
        let mut valid = exit_action("same", 31, "測試\u{7f}📁\"ab\n", None);
        valid.hash = "f7c80c49c4615b1df42a26ac029aab7c010c797423a99a3e62b061d791411c00".into();
        assert_eq!(ops_action_hash(&valid).unwrap(), valid.hash);
        let mut changed = valid.clone();
        changed.command.push('x');
        let mut actions = (0..40)
            .map(|i| exit_action(&format!("op-{i}"), i, "exec", None))
            .collect::<Vec<_>>();
        actions.insert(0, changed.clone());
        let mut receipts = vec![
            exit_receipt("old", &valid.hash, 99),
            exit_receipt("z", &valid.hash, 101),
            exit_receipt("same", &valid.hash, 100),
            exit_receipt("a", &valid.hash, 100),
        ];
        receipts.extend((0..32).map(|_| exit_receipt("same", &valid.hash, 101)));
        let check = |actions: &[OperatorActionRecord]| {
            receipt_verdicts_in_window(actions, &receipts, Some(100))
        };
        assert_eq!(check(&actions).mismatches.len(), 35);
        actions.push(valid);
        actions.push(changed);
        let result = check(&actions);
        assert_eq!(result.outside_window, 1);
        assert_eq!(
            result.mismatches,
            ["z", "a"].map(|op_id| WitnessVerdict::OpsReceiptMismatch {
                op_id: op_id.into()
            })
        );
    }

    /// A-02：窗內 mismatch 仍被抓到；窗外的簽收不判 mismatch，但有計數。
    #[test]
    fn m5_exit_a02_receipts_outside_audit_window_are_counted_not_mismatched() {
        let receipts = vec![
            exit_receipt("old-1", &"a".repeat(64), 50),
            exit_receipt("old-2", &"b".repeat(64), 99),
            exit_receipt("in-1", &"c".repeat(64), 100),
            exit_receipt("in-2", &"d".repeat(64), 500),
        ];
        let audit = receipt_verdicts_in_window(&[], &receipts, Some(100));
        assert_eq!(audit.outside_window, 2);
        assert_eq!(
            audit.mismatches,
            vec![
                WitnessVerdict::OpsReceiptMismatch {
                    op_id: "in-1".to_owned()
                },
                WitnessVerdict::OpsReceiptMismatch {
                    op_id: "in-2".to_owned()
                },
            ]
        );
        // 無窗：全部判定（維持原行為）。
        let all = receipt_verdicts_in_window(&[], &receipts, None);
        assert_eq!((all.mismatches.len(), all.outside_window), (4, 0));
    }
}
