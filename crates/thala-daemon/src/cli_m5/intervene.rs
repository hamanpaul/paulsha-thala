//! M5 CLI 子命令 `intervene`（規格 §4.14、§6.2、§6.4、§6.5、§6.6）。
//!
//! `--kind`、`--action`、`--as` 以字串接收、由 handler 對凍結 taxonomy 判定：未知值依 §6.2 第 2 點
//! 必須為 `REFUSED`（退出碼 3），若在 clap 階段解析會變成用法錯誤（退出碼 2）。
//! `--classify` 的 `--reason` 必填、`--as`／`--signoff` 只能搭配 `--classify`，由 handler 檢查。
//!
//! 各 handler 的回傳依 §6.2：`REFUSED`→`CliError::Rejected`（退出 3）、用法錯→`CliError::Input`
//! （退出 2）、store 寫入錯→`CliError::Store`（退出 4）。動態細節先 `eprintln!`／`stdout` 再回
//! `Err`，讓 `CliError` 只收 `&'static str`。

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use super::ops::{self, OpsLoadError};
use crate::cli::CliError;
use crate::config::DaemonConfig;

use rusqlite::Connection;
use thala_domain::decision::{decision_for_answer, AnswerRecord, Decision};
use thala_domain::ids::{ClaimId, DecisionId, NonEmptyString, Seq};
use thala_domain::intervention::{
    candidate_intervention_kinds, follow_up_issue_marker, not_counted_intervention_kinds,
    CommandClassRecord, InterventionActionKind, InterventionKind, InterventionRecord,
    InterventionSourceKind, OperatorActionRecord, OperatorAuditVerdict,
};
use thala_domain::measurement::{cohort_item_key, TAXONOMY_REVISION};
use thala_store::connection::{open_checked, StoreConnectionReceipt, StoreError};
use thala_store::facts::{
    load_active_measurement_freeze, load_claim_facts, load_derived_view, load_intervention,
    load_intervention_follow_ups, load_interventions,
};
use thala_store::write::{
    confirm_witness_baseline, record_intervention, record_intervention_follow_up,
    request_follow_up_issue_refresh, retract_intervention,
};

/// `--occurred` 的允許窗口：事件不得早於現在減七天（§6.5 第 1 點）。
const BREAK_GLASS_MAX_AGE_SECS: u64 = 7 * 24 * 60 * 60;

/// `thala intervene` 的參數。
#[derive(Debug, clap::Args)]
pub(crate) struct InterveneArgs {
    #[command(subcommand)]
    command: InterveneCommand,
}

#[derive(Debug, clap::Subcommand)]
enum InterveneCommand {
    /// 記錄一筆介入（主 agent 申報；帶 --answer 時同交易寫 manual_recovery decision）。
    Record(RecordArgs),
    /// 列出未分類的營運動作，或以 --classify 將其歸類。
    Unclassified(UnclassifiedArgs),
    /// break-glass 事後登記 bug issue（issue 須位於凍結的 source_repo）。
    FollowUp(FollowUpArgs),
    /// 重設 state witness 基線（本身是一列介入，需附註記）。
    ConfirmWitness(ConfirmWitnessArgs),
    /// 沖銷誤報的 witness 或 mutation 偵測介入列（需 owner 簽註）。
    Retract(RetractArgs),
}

#[derive(Debug, clap::Args)]
struct RecordArgs {
    /// claim id；只有 break_glass 可省略。
    #[arg(long, value_name = "CLAIM")]
    claim: Option<String>,
    /// InterventionKind 的 snake_case 名稱（例 manual_retry）。
    #[arg(long, value_name = "KIND")]
    kind: String,
    /// 介入說明。
    #[arg(long, value_name = "DETAIL")]
    detail: String,
    /// InterventionActionKind 的 snake_case 名稱，可重複。
    #[arg(long = "action", value_name = "ACTION")]
    actions: Vec<String>,
    /// 回答檔（AnswerRecord JSON）；需搭配 --question。
    #[arg(long, value_name = "PATH", requires = "question")]
    answer: Option<PathBuf>,
    /// status 顯示的問題索引，從 0 起；需搭配 --answer。
    #[arg(long, value_name = "INDEX", requires = "answer")]
    question: Option<usize>,
    /// 事件實際發生的 UNIX 時刻（break_glass 必填）。
    #[arg(long, value_name = "UNIX")]
    occurred: Option<u64>,
}

#[derive(Debug, clap::Args)]
struct UnclassifiedArgs {
    /// 要歸類的 op_id；亦可用 --classify OP。
    #[arg(value_name = "OP", conflicts_with = "classify")]
    op_id: Option<String>,
    /// 要歸類的 op_id（ops.jsonl 的 op_id）；省略則列出未分類清單。
    #[arg(long, value_name = "OP")]
    classify: Option<String>,
    /// Owner 指定受影響最大的單一 claim；須在動作發生當下為 active。
    #[arg(long = "claim", value_name = "CLAIM")]
    claims: Vec<String>,
    /// 指定 InterventionKind；只能取凍結映射表的候選，省略時取唯一候選。
    #[arg(long = "as", value_name = "KIND")]
    as_kind: Option<String>,
    /// 四個不計入種類必填的 owner 簽註 id。
    #[arg(long, value_name = "SIGNOFF")]
    signoff: Option<String>,
    /// 歸類原因（與 --classify 併用時必填）。
    #[arg(long, value_name = "TEXT")]
    reason: Option<String>,
    /// 事件實際發生的 UNIX 時刻；只搭配 `--as break_glass`，且必填（≤ 現在、≥ 現在−7 天）。
    #[arg(long, value_name = "UNIX")]
    occurred: Option<u64>,
    /// InterventionActionKind 的 snake_case 名稱，可重複；只搭配 `--as break_glass`，且至少一個。
    #[arg(long = "action", value_name = "ACTION")]
    actions: Vec<String>,
}

#[derive(Debug, clap::Args)]
struct FollowUpArgs {
    /// 要登記的 break-glass 介入 id。
    #[arg(long, value_name = "INTERVENTION")]
    intervention: String,
    /// GitHub issue 號（十進位正整數）。
    #[arg(long, value_name = "N")]
    issue: String,
    /// 無凍結時必填的 repo；凍結期間取凍結的 source_repo（§4.14、F-INT13）。
    #[arg(long, value_name = "REPO")]
    repo: Option<String>,
}

#[derive(Debug, clap::Args)]
struct ConfirmWitnessArgs {
    /// 要確認的 witness 偵測介入 id。
    #[arg(long, value_name = "INTERVENTION")]
    intervention: String,
    /// 重設基線的說明。
    #[arg(long, value_name = "TEXT")]
    note: String,
}

#[derive(Debug, clap::Args)]
struct RetractArgs {
    /// 要沖銷的介入 id。
    #[arg(long, value_name = "INTERVENTION")]
    intervention: String,
    /// owner 簽註 id。
    #[arg(long, value_name = "SIGNOFF")]
    signoff: Option<String>,
    /// 沖銷原因。
    #[arg(long, value_name = "TEXT")]
    reason: String,
}

/// 執行 `thala intervene`。
pub(crate) fn run(
    args: &InterveneArgs,
    config: &DaemonConfig,
    environment: &BTreeMap<String, String>,
) -> Result<String, CliError> {
    match &args.command {
        InterveneCommand::Record(record) => handle_record(record, config, environment),
        InterveneCommand::Unclassified(unclassified) => {
            handle_unclassified(unclassified, config, environment)
        }
        InterveneCommand::ConfirmWitness(confirm) => {
            handle_confirm_witness(confirm, config, environment)
        }
        InterveneCommand::Retract(retract) => handle_retract(retract, config),
        InterveneCommand::FollowUp(follow_up) => handle_follow_up(follow_up, config),
    }
}

/// 歸類時共用的凍結映射與 ops 稽核結果（§6.4 第 4～5 點）。
struct OpsView<'a> {
    actions: &'a [OperatorActionRecord],
    unclassified: &'a [String],
    idle: &'a [ops::IdleOp],
    command_map: &'a [CommandClassRecord],
    taxonomy_revision: String,
}

/// §6.4 第 4～5 點：無 `--classify` 列出未分類的變更動作；有則依凍結命令映射歸類（K 只能取候選；§6.3）。
/// host 經 stdin 唯讀匯入 ops.jsonl；明示 `THALA_OPS_LOG` 時沿用檔案匯入。
/// 缺、空、不可讀、格式錯或鏈斷一律 `REFUSED`（fail-closed）。
fn handle_unclassified(
    args: &UnclassifiedArgs,
    config: &DaemonConfig,
    environment: &BTreeMap<String, String>,
) -> Result<String, CliError> {
    // 先判定用法錯誤，避免 ops 路徑或 store 狀態把退出碼 2 蓋成 REFUSED／store 錯誤。
    if args.claims.len() > 1 {
        return Err(CliError::Input(
            "--claim 只接受單一 claim，不可重複；請由 owner 指定受影響最大的 claim，其他 claim 不重複計入",
        ));
    }
    let op_id = args.classify.as_deref().or(args.op_id.as_deref());
    if op_id.is_none()
        && (!args.claims.is_empty()
            || args.as_kind.is_some()
            || args.signoff.is_some()
            || args.reason.is_some()
            || args.occurred.is_some()
            || !args.actions.is_empty())
    {
        return Err(CliError::Input(
            "--claim／--as／--signoff／--reason／--occurred／--action 必須搭配 OP 或 --classify OP",
        ));
    }
    if op_id.is_some()
        && (args.occurred.is_some() || !args.actions.is_empty())
        && args
            .as_kind
            .as_deref()
            .is_some_and(|kind| kind != "break_glass")
    {
        return Err(CliError::Input(
            "--occurred／--action 只能搭配 --as break_glass",
        ));
    }
    let classification = op_id
        .map(|op_id| {
            let reason = args
                .reason
                .as_deref()
                .ok_or(CliError::Input("--classify 必須搭配 --reason"))?;
            let detail =
                NonEmptyString::new(reason).map_err(|_| CliError::Input("--reason 不能為空"))?;
            Ok::<_, CliError>((op_id, detail))
        })
        .transpose()?;
    let actions = match ops_log_path(environment) {
        Some(path) => ops::load_ops_actions(&path),
        None => {
            use std::io::IsTerminal;
            let input = std::io::stdin();
            if input.is_terminal() {
                return Err(ops_load_refused(OpsLoadError::Missing));
            }
            ops::read_ops_actions(input.lock())
        }
    }
    .map_err(ops_load_refused)?;
    if actions.is_empty() {
        return Err(ops_load_refused(OpsLoadError::Missing));
    }
    let receipt = open_checked(
        Path::new(&config.paths.state_db),
        &crate::cli::current_schema_range(),
        true,
    )
    .map_err(|_| CliError::Store)?;
    let (command_map, taxonomy_revision) =
        match load_active_measurement_freeze(&receipt).map_err(|_| CliError::Store)? {
            Some((freeze, _)) => (freeze.command_map, freeze.taxonomy_revision),
            None => (Vec::new(), TAXONOMY_REVISION.to_owned()),
        };
    let classified = load_interventions(&receipt)
        .map_err(|_| CliError::Store)?
        .into_iter()
        .filter_map(|record| record.op_id)
        .collect::<BTreeSet<_>>();
    let audit = ops::audit_actions_with_store(&actions, &receipt, &classified, &command_map)
        .map_err(|_| CliError::Store)?;
    let unclassified = match audit.verdict {
        OperatorAuditVerdict::Clean => Vec::new(),
        OperatorAuditVerdict::Unclassified { op_ids } => op_ids,
        OperatorAuditVerdict::ChainBroken { at_op_id } => {
            eprintln!("ops.jsonl 雜湊鏈斷於 {at_op_id}，未分類清單不可信");
            return Err(CliError::Rejected("ops 鏈斷裂（REFUSED）"));
        }
        OperatorAuditVerdict::Missing => {
            return Err(CliError::Rejected(
                "ops.jsonl 無任何紀錄，稽核不得視為 Clean（REFUSED）",
            ));
        }
    };
    let view = OpsView {
        actions: &actions,
        unclassified: &unclassified,
        idle: &audit.idle_ops,
        command_map: &command_map,
        taxonomy_revision,
    };
    match classification {
        None => Ok(format_unclassified(&view)),
        Some((op_id, detail)) => classify_unclassified_op(&receipt, args, op_id, detail, &view),
    }
}

/// 列出未分類動作：每筆含 op_id、command、旗標名與候選種類（只顯示名稱，不顯示旗標值）。
fn format_unclassified(view: &OpsView<'_>) -> String {
    let mut lines = Vec::new();
    if view.unclassified.is_empty() {
        lines.push("未分類的營運動作：無".to_owned());
    } else {
        lines.push(format!(
            "未分類的營運動作 {} 筆（以 --classify OP [--claim C] [--as K] --reason R [--signoff S] 歸類；exec-root 白名單外變更以 --as break_glass --occurred UNIX --action A 歸為 break_glass）：",
            view.unclassified.len()
        ));
        for op_id in view.unclassified {
            let Some(action) = view.actions.iter().find(|action| &action.op_id == op_id) else {
                continue;
            };
            let candidates = kind_names(&candidate_intervention_kinds(action, view.command_map));
            lines.push(format!(
                "{op_id}\tcommand={}\tflags={}\tcandidates={candidates}",
                action.command,
                action.flag_names.join(",")
            ));
        }
    }
    // r41（§14.3e 裁決 (c)）：窗內無未結案 active claim 的 idle 動作不需歸類，逐筆列出 op_id 與原因。
    if !view.idle.is_empty() {
        lines.push(format!(
            "窗內 idle 營運動作 {} 筆（不需歸類，不擋定稿）：",
            view.idle.len()
        ));
        for idle in view.idle {
            let command = view
                .actions
                .iter()
                .find(|action| action.op_id == idle.op_id)
                .map_or("", |action| action.command.as_str());
            lines.push(format!(
                "{}\tcommand={command}\treason={}",
                idle.op_id, idle.reason
            ));
        }
    }
    lines.join("\n")
}

/// `--classify OP`：只接受未分類的變更動作；K 必須在映射候選內，候選唯一時可省略 `--as`（§6.4 第 4 點）。
/// 不計入種類必須有 `--signoff`（SQL CHECK 亦擋）；`break_glass`（owner 裁決，§14.3e）只在候選含它時可選，
/// 必須帶 `--occurred` 與 `--action`，並以 `classified_from_operator_action` 綁定該動作自己的 op_id
/// （exec-root 白名單外的變更因此不會永遠未分類，也不會硬歸成別的計入種類而重複計數）；
/// `malfunction_decision` 綁該動作在 `decision_clock.op_id` 上唯一的 decision（§6.2 第 2 點）。
fn classify_unclassified_op(
    receipt: &StoreConnectionReceipt,
    args: &UnclassifiedArgs,
    op_id: &str,
    detail: NonEmptyString,
    view: &OpsView<'_>,
) -> Result<String, CliError> {
    let action = view
        .actions
        .iter()
        .find(|action| action.op_id == op_id)
        .ok_or(CliError::Rejected("ops.jsonl 找不到此 op_id（REFUSED）"))?;
    if view.idle.iter().any(|idle| idle.op_id == op_id) {
        eprintln!("{op_id} 為窗內 idle（凍結後無未結案 active claim），不需人工歸類");
        return Err(CliError::Rejected("idle 營運動作不需人工歸類（REFUSED）"));
    }
    if !view.unclassified.iter().any(|pending| pending == op_id) {
        eprintln!("{op_id} 已分類、不是變更動作，或依映射自動不計入");
        return Err(CliError::Rejected("此動作不需人工歸類（REFUSED）"));
    }

    let candidates = candidate_intervention_kinds(action, view.command_map);
    let kind = match args.as_kind.as_deref() {
        Some(raw) => {
            let kind = parse_kind(raw)?;
            if !candidates.contains(&kind) {
                eprintln!("{raw} 不在此動作的映射候選內：{}", kind_names(&candidates));
                return Err(CliError::Rejected(
                    "介入種類不在凍結映射的候選內（REFUSED）",
                ));
            }
            kind
        }
        None => {
            let listed = candidates.iter().copied().collect::<Vec<_>>();
            match listed.as_slice() {
                [only] => *only,
                _ => {
                    eprintln!(
                        "映射候選不唯一，必須以 --as 指定介入種類：{}",
                        kind_names(&candidates)
                    );
                    return Err(CliError::Rejected(
                        "映射候選不唯一，必須以 --as 指定（REFUSED）",
                    ));
                }
            }
        }
    };
    let now = unix_now();
    let break_glass = if kind == InterventionKind::BreakGlass {
        Some(break_glass_input(args, now)?)
    } else if args.occurred.is_some() || !args.actions.is_empty() {
        return Err(CliError::Input(
            "--occurred／--action 只能搭配 --as break_glass",
        ));
    } else {
        None
    };
    let signoff = args
        .signoff
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned);
    let counted = !not_counted_intervention_kinds().contains(&kind);
    if !counted && signoff.is_none() {
        eprintln!(
            "不計入種類 {} 必須以 --signoff 附 owner 簽註",
            kind_name(kind)
        );
        return Err(CliError::Rejected("不計入種類必須附 owner 簽註（REFUSED）"));
    }
    // break_glass 的事件時刻由 owner 宣告（已驗證窗口）；其他種類取 hook 記錄的動作時刻。
    let occurred = break_glass
        .as_ref()
        .map_or(action.at_unix_ms / 1_000, |(occurred, _)| *occurred);
    let (claim, detail) = match args.claims.first() {
        Some(owner_claim) => {
            let claim = validate_claim(owner_claim)?;
            if action
                .claim
                .as_deref()
                .is_some_and(|bound| bound != claim.as_ref())
            {
                return Err(CliError::Rejected(
                    "owner 指定的 claim 與 hook 已記錄的 claim 不符，不可轉移歸屬（REFUSED）",
                ));
            }
            validate_owner_claim(receipt, &claim, occurred, now)?;
            let detail = NonEmptyString::new(&format!(
                "owner 指定 claim {claim}（受影響最大；其他 claim 不重複計入）：{}",
                detail.as_str()
            ))
            .map_err(|_| CliError::Input("歸屬說明不能為空"))?;
            (Some(claim), detail)
        }
        None => match action.claim.as_deref() {
            Some(bound) => (Some(validate_claim(bound)?), detail),
            // break_glass 可無 claim（§6.5 第 1 點）：只列報表未歸屬區。
            None if break_glass.is_some() => (None, detail),
            None => {
                return Err(CliError::Rejected(
                    "此動作沒有 claim，須以 --claim 指定受影響最大的 active claim（REFUSED）",
                ));
            }
        },
    };
    let decision = match (kind, claim.as_ref()) {
        (InterventionKind::MalfunctionDecision, Some(claim)) => {
            Some(decision_bound_to_op(receipt, op_id, claim)?)
        }
        _ => None,
    };

    let record = InterventionRecord {
        id: String::new(),
        claim,
        freeze: None, // store 依 active 凍結補 freeze
        taxonomy_revision: view.taxonomy_revision.clone(),
        kind,
        source: InterventionSourceKind::ClassifiedFromOperatorAction,
        actions: break_glass.map(|(_, actions)| actions).unwrap_or_default(),
        detail,
        decision,
        op_id: Some(op_id.to_owned()),
        signoff,
        detection_key: None,
        // 事件時刻不得晚於現在（hook 動作時刻或已驗證的 --occurred）。
        occurred_unix: occurred.min(now),
        recorded_unix: now,
        recorded_seq: Seq(0),
    };
    let written = record_intervention(receipt, &record, None).map_err(classify_write_error)?;
    if kind == InterventionKind::BreakGlass {
        return Ok(format_break_glass_recorded(&written));
    }
    Ok(format!(
        "已歸類營運動作 {op_id} 為 {}（{}）；介入 {}",
        kind_name(kind),
        if counted { "計入" } else { "不計入" },
        written.id
    ))
}

/// `--as break_glass` 的必要輸入：`--occurred`（§6.5 第 1 點窗口）與至少一個 `--action`；缺漏為 `REFUSED`。
fn break_glass_input(
    args: &UnclassifiedArgs,
    now: u64,
) -> Result<(u64, BTreeSet<InterventionActionKind>), CliError> {
    let Some(occurred) = args.occurred else {
        eprintln!("break_glass 必須列出實際發生的時刻（--occurred）");
        return Err(CliError::Rejected("break_glass 必須指定 --occurred"));
    };
    validate_occurred(occurred, now)?;
    let actions = parse_actions(&args.actions)?;
    if actions.is_empty() {
        eprintln!("break_glass 必須列出實際動作（--action）");
        return Err(CliError::Rejected("break_glass 必須列出實際動作"));
    }
    Ok((occurred, actions))
}

/// Owner 事後歸屬必須以 op 的事件時刻驗證：提交已完成、尚未結案，且屬於凍結 cohort 或當時開放的 lane。
/// 同一查詢讀取時間與歸屬，缺任何必要證據皆拒絕；已在事件之後結案／關閉 lane 仍可補分類。
fn validate_owner_claim(
    connection: &Connection,
    claim: &ClaimId,
    occurred: u64,
    now: u64,
) -> Result<(), CliError> {
    let active = occurred <= now
        && ops::active_claim_exists_at(connection, Some(claim), occurred)
            .map_err(|_| CliError::Store)?;
    if !active {
        return Err(CliError::Rejected(
            "owner 指定的 claim 在 op 發生當下非 active（須已提交、未結案且在 cohort／開放的 lane 內）（REFUSED）",
        ));
    }
    Ok(())
}

/// `malfunction_decision` 必須綁該動作的 decision：`decision_clock.op_id` 唯一對到同 claim 的一筆 decision。
fn decision_bound_to_op(
    connection: &Connection,
    op_id: &str,
    claim: &ClaimId,
) -> Result<DecisionId, CliError> {
    let ids = connection
        .prepare(
            "SELECT k.decision_id, d.claim_id
             FROM decision_clock k JOIN decisions d USING(decision_id)
             WHERE k.op_id = ?1 ORDER BY k.decision_id",
        )
        .and_then(|mut statement| {
            statement
                .query_map([op_id], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?))
                })?
                .collect::<Result<Vec<_>, _>>()
        })
        .map_err(|_| CliError::Store)?;
    match ids.as_slice() {
        [(id, Some(owner))] if owner == claim.as_ref() => Ok(DecisionId::from(id.clone())),
        _ => {
            eprintln!("此動作沒有唯一綁定且屬於同一 claim 的 decision（decision_clock.op_id），無法歸為 malfunction_decision");
            Err(CliError::Rejected(
                "malfunction_decision 必須綁定該動作的 decision（REFUSED）",
            ))
        }
    }
}

/// 只接受明示的檔案路徑；其餘由 host 經 stdin 交付，不猜測容器路徑。
fn ops_log_path(environment: &BTreeMap<String, String>) -> Option<PathBuf> {
    environment
        .get("THALA_OPS_LOG")
        .filter(|value| !value.trim().is_empty())
        .map(PathBuf::from)
}

fn ops_load_refused(error: OpsLoadError) -> CliError {
    let reason = match error {
        OpsLoadError::Missing => "檔案不存在",
        OpsLoadError::Unreadable => "無法讀取",
        OpsLoadError::Malformed => "格式錯誤",
        OpsLoadError::ChainBroken { at_op_id } => {
            eprintln!("ops.jsonl 雜湊鏈斷於 {at_op_id}，未分類清單不可信");
            return CliError::Rejected("ops 鏈斷裂（REFUSED）");
        }
    };
    eprintln!("ops.jsonl 唯讀匯入失敗：{reason}");
    CliError::Rejected("ops.jsonl 不存在、不可讀或格式錯誤（REFUSED）")
}

fn classify_write_error(error: StoreError) -> CliError {
    let refused = match &error {
        StoreError::InvalidData(message) => message.starts_with("REFUSED"),
        StoreError::Sqlite(error) => {
            error.sqlite_error_code() == Some(rusqlite::ErrorCode::ConstraintViolation)
        }
        _ => false,
    };
    eprintln!("{error}");
    if refused {
        CliError::Rejected("歸類被拒（REFUSED）")
    } else {
        CliError::Store
    }
}

fn kind_name(kind: InterventionKind) -> String {
    serde_json::to_value(kind)
        .ok()
        .and_then(|value| value.as_str().map(str::to_owned))
        .unwrap_or_default()
}

fn kind_names(kinds: &BTreeSet<InterventionKind>) -> String {
    kinds
        .iter()
        .map(|kind| kind_name(*kind))
        .collect::<Vec<_>>()
        .join(",")
}

/// §6.5 第 3 點：登記 break-glass 的 bug issue 並排入 forge worker 讀回；CLI 不持有 token、也不等待。
fn handle_follow_up(args: &FollowUpArgs, config: &DaemonConfig) -> Result<String, CliError> {
    validate_issue_number(&args.issue)?;

    let receipt = open_checked(
        Path::new(&config.paths.state_db),
        &crate::cli::current_schema_range(),
        true,
    )
    .map_err(|_| CliError::Store)?;
    let frozen_repo = load_active_measurement_freeze(&receipt)
        .map_err(|_| CliError::Store)?
        .map(|(freeze, _)| freeze.source_repo);
    let repo = match frozen_repo {
        Some(repo) => {
            if args
                .repo
                .as_deref()
                .is_some_and(|provided| provided != repo)
            {
                eprintln!("凍結期間 follow-up issue 必須位於 source_repo：{repo}");
                return Err(CliError::Rejected(
                    "follow-up issue 必須在凍結的 source_repo（REFUSED）",
                ));
            }
            repo
        }
        None => match args.repo.as_deref().filter(|repo| !repo.trim().is_empty()) {
            Some(repo) => repo.to_owned(),
            None => {
                eprintln!("目前沒有 active freeze，必須以 --repo 指定 follow-up issue 所屬 repo");
                return Err(CliError::Rejected(
                    "無 active freeze 時 follow-up 必須指定 --repo（REFUSED）",
                ));
            }
        },
    };
    let issue =
        cohort_item_key(&repo, &args.issue).ok_or(CliError::Input("repo 或 issue 格式錯誤"))?;

    // break-glass-only 與凍結 source_repo 守門由既有 0006 trigger 執行；其拒絕轉為 REFUSED。
    let written = record_intervention_follow_up(&receipt, &args.intervention, &issue, unix_now())
        .map_err(follow_up_write_error)?;

    // record_intervention_follow_up 亦原子地建立請求；再次呼叫可安全去重，確保此 CLI 路徑
    // 明確遵守「登記後請求 refresh」契約，而不等待 forge worker。
    request_follow_up_issue_refresh(&receipt, &issue).map_err(|error| {
        eprintln!("建立 follow-up issue 讀回請求失敗：{error}");
        CliError::Store
    })?;

    let follow_ups = load_intervention_follow_ups(&receipt).map_err(|_| CliError::Store)?;
    let interventions = load_interventions(&receipt).map_err(|_| CliError::Store)?;
    let summaries = follow_ups
        .iter()
        .filter(|follow_up| follow_up.issue == issue)
        .filter_map(|follow_up| {
            interventions
                .iter()
                .find(|record| record.id == follow_up.intervention)
                .map(format_follow_up_summary)
        })
        .collect::<Vec<_>>();

    Ok(format!(
        "已登記 follow-up issue {}#{}。建議 issue 文字：\n{}",
        written.issue.repo,
        written.issue.issue,
        summaries.join("\n")
    ))
}

fn validate_issue_number(issue: &str) -> Result<(), CliError> {
    if issue.is_empty()
        || issue.len() > 10
        || issue.starts_with('0')
        || !issue.bytes().all(|byte| byte.is_ascii_digit())
        || issue.parse::<u64>().is_err()
    {
        return Err(CliError::Input("issue 必須是十進位正整數"));
    }
    Ok(())
}

fn format_follow_up_summary(record: &InterventionRecord) -> String {
    let actions = record
        .actions
        .iter()
        .filter_map(|action| serde_json::to_value(action).ok())
        .filter_map(|value| value.as_str().map(str::to_owned))
        .collect::<Vec<_>>()
        .join(",");
    let claim = record.claim.as_ref().map_or("無", |claim| claim.as_ref());
    format!(
        "{} — claim={}、occurred_unix={}、actions={}",
        follow_up_issue_marker(&record.id),
        claim,
        record.occurred_unix,
        actions
    )
}

fn follow_up_write_error(error: StoreError) -> CliError {
    let refused = match &error {
        StoreError::InvalidData(message) => message.starts_with("REFUSED"),
        StoreError::Sqlite(error) => {
            error.sqlite_error_code() == Some(rusqlite::ErrorCode::ConstraintViolation)
        }
        _ => false,
    };
    eprintln!("follow-up 登記失敗：{error}");
    if refused {
        CliError::Rejected("follow-up 登記被拒（REFUSED）")
    } else {
        CliError::Store
    }
}

/// break_glass 登記後的摘要與 follow-up issue 指引（`record` 與 `unclassified --as break_glass` 共用）。
fn format_break_glass_recorded(written: &InterventionRecord) -> String {
    let marker = follow_up_issue_marker(&written.id);
    let actions = written
        .actions
        .iter()
        .filter_map(|action| serde_json::to_value(action).ok())
        .filter_map(|value| value.as_str().map(str::to_owned))
        .collect::<Vec<_>>()
        .join(",");
    let claim = written.claim.as_ref().map_or("無", |claim| claim.as_ref());
    format!(
        "已記錄介入 {id}（break_glass）；事件摘要：claim={claim}、occurred_unix={occurred}、actions={actions}。\n請在凍結 source_repo 開 bug issue，issue 內容原樣包含這行標記：{marker}，再執行 `thala intervene follow-up --intervention {id} --issue <N>`。",
        id = written.id,
        occurred = written.occurred_unix,
    )
}

/// `thala intervene record`：`ManualRecovery` 唯一 production 寫入點（§6.2、I-IN2）。
fn handle_record(
    args: &RecordArgs,
    config: &DaemonConfig,
    environment: &BTreeMap<String, String>,
) -> Result<String, CliError> {
    let kind = parse_kind(&args.kind)?;
    let actions = parse_actions(&args.actions)?;
    let claim = match &args.claim {
        Some(value) => Some(validate_claim(value)?),
        None => None,
    };
    let detail =
        NonEmptyString::new(&args.detail).map_err(|_| CliError::Input("detail 不能為空"))?;
    let now = unix_now();

    // §6.5 第 1 點：break_glass 的 `--occurred` 必填、≤ now、≥ now−7 天；其他種類省略則取 now。
    let is_break_glass = kind == InterventionKind::BreakGlass;
    if is_break_glass {
        let Some(occurred_value) = args.occurred else {
            eprintln!("break_glass 必須列出實際發生的時刻（--occurred）");
            return Err(CliError::Rejected("break_glass 必須指定 --occurred"));
        };
        validate_occurred(occurred_value, now)?;
    } else if claim.is_none() {
        eprintln!("非 break_glass 介入必須指定 --claim");
        return Err(CliError::Rejected("非 break_glass 介入必須指定 claim"));
    }
    if is_break_glass && actions.is_empty() {
        eprintln!("break_glass 必須列出實際動作");
        return Err(CliError::Rejected("break_glass 必須列出實際動作"));
    }

    // 開啟一次連線，讓載入問題、寫介入與寫 decision 同一條連線（record_intervention 內部再開 IMMEDIATE 交易）。
    let range = crate::cli::current_schema_range();
    let receipt = open_checked(Path::new(&config.paths.state_db), &range, true)
        .map_err(|_| CliError::Store)?;

    // `--answer FILE --question N`：比照 cli.rs decide 載入 derived view／claim facts，
    // 用 decision_for_answer 產生 Decision（origin=ManualRecovery），傳給 record_intervention。
    let answer = build_manual_recovery_decision(
        &receipt,
        claim.as_ref(),
        args.answer.as_deref(),
        args.question,
    )?;

    let taxonomy_revision = load_active_measurement_freeze(&receipt)
        .map_err(|_| CliError::Store)?
        .map(|(freeze, _)| freeze.taxonomy_revision)
        .unwrap_or_else(|| TAXONOMY_REVISION.to_owned());

    let record = InterventionRecord {
        id: String::new(),
        claim,
        freeze: None, // store 依 active 凍結補 freeze
        taxonomy_revision,
        kind,
        source: InterventionSourceKind::MainAgentDeclared,
        actions,
        detail,
        decision: None,
        op_id: environment
            .get("THALA_OP_ID")
            .filter(|value| !value.trim().is_empty())
            .cloned(),
        signoff: None,
        detection_key: None,
        occurred_unix: args.occurred.unwrap_or(now),
        recorded_unix: now,
        recorded_seq: Seq(0),
    };

    let written = match record_intervention(&receipt, &record, answer.as_ref()) {
        Ok(written) => written,
        Err(error) => {
            let detail = error.to_string();
            if detail.contains("REFUSED") {
                eprintln!("{detail}");
                return Err(CliError::Rejected("介入記錄被拒（REFUSED）"));
            }
            eprintln!("資料庫操作失敗：{detail}");
            return Err(CliError::Store);
        }
    };

    if is_break_glass {
        Ok(format_break_glass_recorded(&written))
    } else {
        Ok(format!("已記錄介入 {}（{}）", written.id, args.kind))
    }
}

/// §6.6 第 4 點：確認偵測列後，交由 store 在同一交易寫介入並重設全部 witness 基線。
fn handle_confirm_witness(
    args: &ConfirmWitnessArgs,
    config: &DaemonConfig,
    environment: &BTreeMap<String, String>,
) -> Result<String, CliError> {
    let note = NonEmptyString::new(&args.note)
        .map_err(|_| CliError::Input("重設 witness 基線必須提供非空 note"))?;
    let receipt = open_checked(
        Path::new(&config.paths.state_db),
        &crate::cli::current_schema_range(),
        true,
    )
    .map_err(|_| CliError::Store)?;
    let detected = load_intervention(&receipt, &args.intervention)
        .map_err(|_| CliError::Store)?
        .ok_or(CliError::Rejected("介入列不存在（REFUSED）"))?;
    if detected.source != InterventionSourceKind::DetectedByWitness {
        return Err(CliError::Rejected(
            "只能確認 witness 自動寫入的介入列（REFUSED）",
        ));
    }
    let taxonomy_revision = load_active_measurement_freeze(&receipt)
        .map_err(|_| CliError::Store)?
        .map(|(freeze, _)| freeze.taxonomy_revision)
        .unwrap_or_else(|| TAXONOMY_REVISION.to_owned());
    let now = unix_now();
    let detail = NonEmptyString::new(&format!(
        "確認 witness 介入 {}，重設基線：{}",
        detected.id,
        note.as_str()
    ))
    .map_err(|_| CliError::Input("重設 witness 基線必須提供非空 note"))?;
    let record = InterventionRecord {
        id: String::new(),
        claim: detected.claim,
        freeze: None, // store 依 active 凍結補 freeze
        taxonomy_revision,
        kind: InterventionKind::BreakGlass,
        source: InterventionSourceKind::MainAgentDeclared,
        actions: BTreeSet::from([InterventionActionKind::DirectDb]),
        detail,
        decision: None,
        op_id: environment
            .get("THALA_OP_ID")
            .filter(|value| !value.trim().is_empty())
            .cloned(),
        signoff: None,
        detection_key: None,
        occurred_unix: now,
        recorded_unix: now,
        recorded_seq: Seq(0),
    };
    let written =
        confirm_witness_baseline(&receipt, &detected.id, &record).map_err(witness_write_error)?;
    Ok(format!(
        "已確認 witness 介入 {}，重設基線並記錄介入 {}",
        args.intervention, written.id
    ))
}

/// §6.6 第 4～5 點：來源守門與 mutation 的兩表沖銷均由 store 交易／觸發器處理。
fn handle_retract(args: &RetractArgs, config: &DaemonConfig) -> Result<String, CliError> {
    let signoff = args
        .signoff
        .as_deref()
        .filter(|value| !value.trim().is_empty())
        .ok_or(CliError::Rejected(
            "沖銷必須指定 owner 簽註 --signoff（REFUSED）",
        ))?;
    let reason =
        NonEmptyString::new(&args.reason).map_err(|_| CliError::Input("沖銷原因不能為空"))?;
    let receipt = open_checked(
        Path::new(&config.paths.state_db),
        &crate::cli::current_schema_range(),
        true,
    )
    .map_err(|_| CliError::Store)?;
    let written = retract_intervention(
        &receipt,
        &args.intervention,
        signoff,
        reason.as_str(),
        unix_now(),
    )
    .map_err(witness_write_error)?;
    Ok(format!(
        "已沖銷 witness 介入 {}（owner 簽註 {}）；原列保留",
        written.intervention, written.signoff
    ))
}

/// 觸發器／契約拒絕是 REFUSED；連線、I/O 等 store 錯誤仍回退出碼 4。
fn witness_write_error(error: StoreError) -> CliError {
    let refused = match &error {
        StoreError::InvalidData(message) => message.starts_with("REFUSED"),
        StoreError::Sqlite(error) => {
            error.sqlite_error_code() == Some(rusqlite::ErrorCode::ConstraintViolation)
        }
        _ => false,
    };
    eprintln!("{error}");
    if refused {
        CliError::Rejected("witness 介入操作被拒（REFUSED）")
    } else {
        CliError::Store
    }
}

/// 載入 `--answer` 對應的開題，用 `decision_for_answer` 產生一筆 origin=ManualRecovery 的
/// Decision；若目前沒有可開的問題或回答不適用則 `REFUSED`。
fn build_manual_recovery_decision(
    receipt: &StoreConnectionReceipt,
    claim: Option<&ClaimId>,
    answer_path: Option<&Path>,
    question: Option<usize>,
) -> Result<Option<Decision>, CliError> {
    let Some(answer_path) = answer_path else {
        return Ok(None);
    };
    let claim = claim.ok_or(CliError::Input("--answer 需搭配 --claim"))?;
    let index = question.ok_or(CliError::Input("--answer 需搭配 --question"))?;

    let view = load_derived_view(receipt, claim)
        .map_err(|_| CliError::Store)?
        .ok_or(CliError::Rejected("目前沒有可回答的問題"))?;
    let question = view
        .questions
        .get(index)
        .cloned()
        .ok_or(CliError::Rejected("問題索引不存在或已失效"))?;
    let facts = load_claim_facts(receipt, claim).map_err(|_| CliError::Store)?;
    let bytes = fs::read(answer_path).map_err(|_| CliError::Input("回答檔無法讀取"))?;
    let answer: AnswerRecord =
        serde_json::from_slice(&bytes).map_err(|_| CliError::Input("AnswerRecord 格式錯誤"))?;
    let kind = decision_for_answer(&question, &answer, &facts)
        .map_err(|_| CliError::Rejected("目前狀態不接受此回答"))?;

    let seq = receipt
        .query_row(
            "SELECT next FROM sequence WHERE name = 'facts'",
            [],
            |row| row.get::<_, i64>(0),
        )
        .map_err(|_| CliError::Store)?;
    let seq = u64::try_from(seq).map_err(|_| CliError::Store)?;
    Ok(Some(Decision {
        id: DecisionId::from(format!("manual-recovery-{seq}")),
        claim: Some(claim.clone()),
        kind,
        seq: Seq(seq),
    }))
}

/// `--occurred` ≤ now 且 ≥ now−7 天（§6.5 第 1 點）。
fn validate_occurred(occurred_unix: u64, now: u64) -> Result<(), CliError> {
    if occurred_unix > now {
        eprintln!("介入事件時刻不得晚於現在");
        return Err(CliError::Rejected("介入事件時刻不得晚於記錄時刻"));
    }
    if occurred_unix < now.saturating_sub(BREAK_GLASS_MAX_AGE_SECS) {
        eprintln!("介入事件不得早於七天之前");
        return Err(CliError::Rejected("介入事件不得早於七天之前"));
    }
    Ok(())
}

/// 解讀 `--kind` 為 `InterventionKind`；未知值依 §6.2 第 2 點為 `REFUSED`（退出 3）。
fn parse_kind(raw: &str) -> Result<InterventionKind, CliError> {
    let kind = match raw {
        "manual_retry" => InterventionKind::ManualRetry,
        "manual_agent_switch" => InterventionKind::ManualAgentSwitch,
        "takeover" => InterventionKind::Takeover,
        "manual_git_fix" => InterventionKind::ManualGitFix,
        "data_supplement" => InterventionKind::DataSupplement,
        "break_glass" => InterventionKind::BreakGlass,
        "forced_reconcile" => InterventionKind::ForcedReconcile,
        "bypass_override" => InterventionKind::BypassOverride,
        "malfunction_decision" => InterventionKind::MalfunctionDecision,
        "submission" => InterventionKind::Submission,
        "final_approval" => InterventionKind::FinalApproval,
        "spec_question_answer" => InterventionKind::SpecQuestionAnswer,
        "unqualified_reapproval" => InterventionKind::UnqualifiedReapproval,
        other => {
            eprintln!("介入種類不在凍結的分類表：{other}");
            return Err(CliError::Rejected("介入種類不在凍結的分類表"));
        }
    };
    Ok(kind)
}

/// 解讀 `--action`；未知值與 `REFUSED` 同級（退出 3）。
fn parse_actions(raw: &[String]) -> Result<BTreeSet<InterventionActionKind>, CliError> {
    let mut actions = BTreeSet::new();
    for value in raw {
        let action = match value.as_str() {
            "direct_db" => InterventionActionKind::DirectDb,
            "direct_state" => InterventionActionKind::DirectState,
            "direct_workspace" => InterventionActionKind::DirectWorkspace,
            "manual_git" => InterventionActionKind::ManualGit,
            "manual_restart" => InterventionActionKind::ManualRestart,
            "cli_only" => InterventionActionKind::CliOnly,
            other => {
                eprintln!("介入動作不在分類表：{other}");
                return Err(CliError::Rejected("介入動作不在分類表"));
            }
        };
        actions.insert(action);
    }
    Ok(actions)
}

/// 校驗並解析 `--claim`（沿用 cli.rs 的格式守則）。
fn validate_claim(raw: &str) -> Result<ClaimId, CliError> {
    let safe_component = |value: &str| {
        !value.is_empty()
            && !value.starts_with('.')
            && value
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
    };
    let valid_root = !raw.contains('+') && safe_component(raw);
    let valid_child = raw.split_once('+').is_some_and(|(parent, name)| {
        !name.contains('+')
            && safe_component(parent)
            && !name.is_empty()
            && name.len() <= 64
            && name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
    });
    if raw.len() > 128 || (!valid_root && !valid_child) {
        return Err(CliError::Input("claim id 格式不安全"));
    }
    Ok(ClaimId::from(raw))
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use thala_domain::intervention::{counted_intervention_kinds, not_counted_intervention_kinds};

    /// 每個凍結種類的 CLI 名稱必須等於 serde 的 snake_case，且列舉齊全（13 種）。
    #[test]
    fn m5_wp5_record_kind_names_match_frozen_taxonomy() {
        let all = counted_intervention_kinds()
            .into_iter()
            .chain(not_counted_intervention_kinds());
        let mut seen = 0;
        for kind in all {
            let name = serde_json::to_value(kind)
                .expect("kind serializes")
                .as_str()
                .expect("kind is a string")
                .to_owned();
            assert_eq!(parse_kind(&name).expect("known kind"), kind, "{name}");
            seen += 1;
        }
        assert_eq!(seen, 13);
        assert!(parse_kind("made_up_kind").is_err());
    }

    #[test]
    fn m5_wp5_record_action_names_are_closed_set() {
        let names = [
            "direct_db",
            "direct_state",
            "direct_workspace",
            "manual_git",
            "manual_restart",
            "cli_only",
        ];
        let parsed = parse_actions(&names.map(str::to_owned)).expect("known actions");
        assert_eq!(parsed.len(), names.len());
        assert!(parse_actions(&["unknown_action".to_owned()]).is_err());
    }

    #[test]
    fn m5_wp5_claim_validation_accepts_canonical_child_claim_ids() {
        let claim = validate_claim("parent-claim+research").expect("canonical child claim id");
        assert_eq!(claim.as_ref(), "parent-claim+research");

        // Keep the original root id restrictions and the §4.3a child-name bounds.
        for invalid in [
            "",
            ".parent+research",
            "parent+",
            "parent+research/extra",
            "parent++research",
            "parent+research+nested",
            &format!("parent+{}", "r".repeat(65)),
        ] {
            assert!(
                validate_claim(invalid).is_err(),
                "accepted unsafe id {invalid:?}"
            );
        }
        assert!(validate_claim(&format!("{}+research", "p".repeat(121))).is_err());
    }

    #[test]
    fn m5_wp16_child_claim_id_is_legal_in_git_candidate_ref_and_job_branch() {
        let claim = validate_claim("parent-claim+research").expect("canonical child claim id");
        let candidate_ref = format!("refs/thala/candidates/{claim}/candidate-1");
        let job_branch = format!("thala/{claim}/build/1");
        let repository = tempfile::tempdir().expect("temporary repository");

        let git = |args: &[&str]| {
            std::process::Command::new("git")
                .args(args)
                .current_dir(repository.path())
                .output()
                .expect("git command")
        };
        assert!(git(&["init", "--quiet"]).status.success());
        assert!(git(&[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "--quiet",
            "--allow-empty",
            "-m",
            "seed"
        ])
        .status
        .success());
        assert!(git(&["check-ref-format", &candidate_ref]).status.success());
        assert!(git(&["check-ref-format", "--branch", &job_branch])
            .status
            .success());
        assert!(git(&["update-ref", &candidate_ref, "HEAD"])
            .status
            .success());
        assert!(
            git(&["update-ref", &format!("refs/heads/{job_branch}"), "HEAD"])
                .status
                .success()
        );
    }

    /// §6.5 第 1 點：`--occurred` ≤ now 且 ≥ now−7 天；窗口邊界含端點。
    #[test]
    fn m5_wp5_break_glass_occurred_window_bounds() {
        let now = 10_000_000;
        assert!(validate_occurred(now, now).is_ok());
        assert!(validate_occurred(now - BREAK_GLASS_MAX_AGE_SECS, now).is_ok());
        assert!(validate_occurred(now - BREAK_GLASS_MAX_AGE_SECS - 1, now).is_err());
        assert!(validate_occurred(now + 1, now).is_err());
    }

    /// §2.2／owner 裁決：沒有明示檔案時使用 stdin，禁止回退容器 /audit。
    #[test]
    fn m5_wp5_ops_log_path_accepts_only_explicit_environment_path() {
        let mut env = BTreeMap::new();
        env.insert("THALA_OPS_LOG".to_owned(), "/custom/ops.jsonl".to_owned());
        assert_eq!(
            ops_log_path(&env).unwrap(),
            PathBuf::from("/custom/ops.jsonl")
        );

        let empty_env = BTreeMap::new();
        assert!(ops_log_path(&empty_env).is_none());

        let mut blank_env = BTreeMap::new();
        blank_env.insert("THALA_OPS_LOG".to_owned(), "   ".to_owned());
        assert!(ops_log_path(&blank_env).is_none());
    }
}
