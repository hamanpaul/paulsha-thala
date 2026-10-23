//! M5 WP4-5：`thala trial issue skip|add-rc-defect`（規格 §5.3 第 2～3 點、§4.14）。
//!
//! skip 寫一筆 `skip` 事件：`--reason-kind` 只收三種封閉理由（clap 限定，store 的 CHECK 再拒一次），
//! `--evidence`、`--signoff`、`--reason` 必填；issue 以 active 凍結的 `source_repo` 經 `cohort_item_key`
//! 正規化成登記鍵。add-rc-defect 寫一筆 `rc_defect_added` 事件（reason 必填、不給排除通道；其 claim 照常進
//! cohort，S-20）。無 active 凍結 → `REFUSED`。skip 數超過 `skip_cap` 仍寫入，只阻擋定稿（屬 WP6）。
//!
//! 錯誤碼（§12）：REFUSED→退出 3（`CliError::Rejected`）、用法錯→退出 2（`CliError::Input`）、
//! store 錯→退出 4（`CliError::Store`）；動態細節先印到 stderr 再回 Err。

use thala_domain::ids::{NonEmptyString, Seq};
use thala_domain::measurement::{
    cohort_item_key, CohortIssueEventKind, CohortIssueEventRecord, CohortItemKey, IssueSkipReason,
};
use thala_store::connection::StoreError;

use super::trial::{now_unix, open_write, refuse};
use crate::cli::CliError;
use crate::config::DaemonConfig;

/// 解讀 `--reason-kind`（clap 已限定三值，這裡只轉 domain 型別）。
fn parse_skip_reason(text: &str) -> Option<IssueSkipReason> {
    match text {
        "upstream_closed" => Some(IssueSkipReason::UpstreamClosed),
        "duplicate" => Some(IssueSkipReason::Duplicate),
        "not_reproducible_at_base" => Some(IssueSkipReason::NotReproducibleAtBase),
        _ => None,
    }
}

/// `thala trial issue skip`：寫一筆 skip 事件（§5.3 第 2 點、F-ISS6）。
pub(crate) fn skip(
    config: &DaemonConfig,
    issue: &str,
    reason_kind: &str,
    evidence: &str,
    signoff: &str,
    reason: &str,
) -> Result<String, CliError> {
    let Some(skip_reason) = parse_skip_reason(reason_kind) else {
        eprintln!(
            "skip 理由 {reason_kind} 不在 upstream_closed／duplicate／not_reproducible_at_base"
        );
        return Err(CliError::Input("skip 理由不合格"));
    };
    if [evidence, signoff, reason]
        .iter()
        .any(|value| value.trim().is_empty())
    {
        return Err(CliError::Input(
            "skip 的 --evidence、--signoff、--reason 不可為空",
        ));
    }
    let key = write_event(
        config,
        issue,
        CohortIssueEventKind::Skip,
        Some(skip_reason),
        reason,
        Some(evidence),
        Some(signoff),
    )?;
    Ok(format!(
        "OK issue={}#{} kind=skip reason_kind={reason_kind}",
        key.repo, key.issue
    ))
}

/// `thala trial issue add-rc-defect`：追加 RC 缺陷 issue（§5.3 第 3 點、F-ISS4）。
pub(crate) fn add_rc_defect(
    config: &DaemonConfig,
    issue: &str,
    reason: &str,
) -> Result<String, CliError> {
    if reason.trim().is_empty() {
        return Err(CliError::Input("add-rc-defect 的 --reason 不可為空"));
    }
    let key = write_event(
        config,
        issue,
        CohortIssueEventKind::RcDefectAdded,
        None,
        reason,
        None,
        None,
    )?;
    Ok(format!(
        "OK issue={}#{} kind=rc_defect_added",
        key.repo, key.issue
    ))
}

/// 寫一筆 issue 事件：讀 active 凍結（無則 REFUSED）→ 以凍結 source_repo 正規化 issue → 寫入。
/// 回傳正規化後的 issue 鍵。欄位的空白檢查由呼叫端先做（用法錯先於資料庫檢查）。
fn write_event(
    config: &DaemonConfig,
    issue: &str,
    kind: CohortIssueEventKind,
    skip_reason: Option<IssueSkipReason>,
    reason: &str,
    evidence: Option<&str>,
    signoff: Option<&str>,
) -> Result<CohortItemKey, CliError> {
    let connection = open_write(config)?;
    let Some((freeze, _)) = thala_store::facts::load_active_measurement_freeze(&connection)
        .map_err(|_| CliError::Store)?
    else {
        return Err(refuse("沒有 active 凍結，不能登記 issue 事件"));
    };
    let Some(key) = cohort_item_key(&freeze.source_repo, issue) else {
        eprintln!("issue 編號 {issue} 不是合格的 issue 號（N、#N 或 issue URL）");
        return Err(CliError::Input("issue 編號不合格"));
    };
    let record = CohortIssueEventRecord {
        freeze: freeze.freeze_digest,
        issue: key.clone(),
        kind,
        reason: NonEmptyString::new(reason).map_err(|_| CliError::Input("reason 不可為空"))?,
        skip_reason,
        evidence: evidence.map(str::to_owned),
        signoff: signoff.map(str::to_owned),
        recorded_unix: now_unix(),
        recorded_seq: Seq(0),
    };
    thala_store::write::record_cohort_issue_event(&connection, &record).map_err(map_issue_error)?;
    Ok(key)
}

/// issue 事件寫入錯誤：store 的 REFUSED 原樣回報（退出 3）；同一 issue 的同類事件重複（UNIQUE）
/// 或欄位違反資料約束（CHECK）同樣視為拒絕；其餘為 store 錯誤（退出 4）。
fn map_issue_error(error: StoreError) -> CliError {
    match error {
        StoreError::InvalidData(message) if message.starts_with("REFUSED") => refuse(&message),
        StoreError::Sqlite(rusqlite::Error::SqliteFailure(failure, _))
            if failure.code == rusqlite::ErrorCode::ConstraintViolation =>
        {
            refuse("issue 事件違反資料約束（同一 issue 的同類事件已存在，或欄位不合格）")
        }
        _ => CliError::Store,
    }
}
