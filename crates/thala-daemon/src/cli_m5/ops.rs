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
    classify_operator_action, operator_audit_verdict, CommandClassRecord, OperatorActionClassKind,
    OperatorActionRecord, OperatorAuditVerdict, OpsChainReceipt, WitnessVerdict,
};
use thala_store::connection::{open_checked, StoreError};
use thala_store::facts::{load_decisions, load_ops_chain_receipts};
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
fn ops_action_hash(action: &OperatorActionRecord) -> Result<String, serde_json::Error> {
    let payload = serde_json::json!({
        "at_unix_ms": action.at_unix_ms,
        "claim": action.claim,
        "command": action.command,
        "declared_purpose": action.declared_purpose,
        "flag_names": action.flag_names,
        "mutating": action.mutating,
        "op_id": action.op_id,
        "prev_hash": action.prev_hash,
    });
    let json = serde_json::to_string(&payload)?;
    let mut hash = Sha256::new();
    hash.update(action.prev_hash.as_bytes());
    hash.update(b"\n");
    for character in json.chars() {
        if character < '\u{7f}' {
            hash.update([character as u8]);
        } else {
            for unit in character.encode_utf16(&mut [0; 2]) {
                hash.update(format!("\\u{unit:04x}").as_bytes());
            }
        }
    }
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

/// 稽核純函式（§6.4 第 4～5 點）：自動分類 → 判定。
///
/// 回傳 `(verdict, not_counted_ops)`。`not_counted_ops` 只含「變更型且被自動判為不計入」的 op_id
/// （submit；decide 且 op_id 對到最終核准；hook 固定 declared_purpose）；人工簽註的不計入不在此列。
/// 唯讀命令不是介入，不列入。
pub(crate) fn ops_audit(
    actions: &[OperatorActionRecord],
    classified_op_ids: &BTreeSet<String>,
    decision_kinds: &BTreeMap<String, DecisionKind>,
    command_map: &[CommandClassRecord],
) -> (OperatorAuditVerdict, BTreeSet<String>) {
    let mut classified = classified_op_ids.clone();
    let mut not_counted_ops = BTreeSet::new();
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
            OperatorActionClassKind::Unclassified => {}
        }
    }
    (
        operator_audit_verdict(actions, &classified),
        not_counted_ops,
    )
}

/// r2（§6.4 第 6 點）：重算 actions 的內容 hash 後比對已簽收 receipts。供 WP6 使用。
pub fn receipt_verdicts(
    actions: &[OperatorActionRecord],
    receipts: &[OpsChainReceipt],
) -> Vec<WitnessVerdict> {
    receipts
        .iter()
        .filter(|receipt| {
            !actions.iter().any(|action| {
                action.op_id == receipt.op_id
                    && action.hash == receipt.head_hash
                    && ops_action_hash(action).is_ok_and(|hash| hash == receipt.head_hash)
            })
        })
        .map(|receipt| WitnessVerdict::OpsReceiptMismatch {
            op_id: receipt.op_id.clone(),
        })
        .collect()
}

/// 唯讀載入已簽收 receipts 並以 `receipt_verdicts` 比對 actions。
pub fn audit_ops_receipts(
    actions: &[OperatorActionRecord],
    connection: &Connection,
) -> Result<Vec<WitnessVerdict>, StoreError> {
    let receipts = load_ops_chain_receipts(connection)?;
    Ok(receipt_verdicts(actions, &receipts))
}

/// 報表與 `intervene unclassified` 共用的檔案入口：讀 ops.jsonl（唯讀）後稽核。
/// 檔案不存在、不可讀、格式錯或空檔 → `Missing`（fail-closed，不得當 Clean）。
pub fn audit_ops_file(
    path: &Path,
    classified_op_ids: &BTreeSet<String>,
    decision_kinds: &BTreeMap<String, DecisionKind>,
    command_map: &[CommandClassRecord],
) -> (OperatorAuditVerdict, BTreeSet<String>) {
    match load_ops_actions(path) {
        Ok(actions) => ops_audit(&actions, classified_op_ids, decision_kinds, command_map),
        Err(OpsLoadError::ChainBroken { at_op_id }) => (
            OperatorAuditVerdict::ChainBroken { at_op_id },
            BTreeSet::new(),
        ),
        Err(_) => (OperatorAuditVerdict::Missing, BTreeSet::new()),
    }
}

/// 同 `audit_ops_file`，但 decision 種類由 store 的唯讀連線載入（§6.4 第 3 點）。store 讀取失敗回 `Err`，不以 `Missing` 掩蓋。
pub fn audit_ops_log(
    path: &Path,
    connection: &Connection,
    classified_op_ids: &BTreeSet<String>,
    command_map: &[CommandClassRecord],
) -> Result<(OperatorAuditVerdict, BTreeSet<String>), StoreError> {
    let decision_kinds = load_decision_kinds_by_op_id(connection)?;
    Ok(audit_ops_file(
        path,
        classified_op_ids,
        &decision_kinds,
        command_map,
    ))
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
}
