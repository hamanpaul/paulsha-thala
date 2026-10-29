//! §7.2 (d)(s)、§7.5：報表的 witness 欄與已沖銷區；只讀既有 store 查詢，不寫任何列。

use rusqlite::Connection;
use thala_domain::intervention::{worktree_digest_verdict, WitnessVerdict};
use thala_domain::measurement::CohortReportView;
use thala_store::facts::{
    load_intervention_retractions, load_mutation_audit_retractions, load_worktree_digests,
    mutation_audit_findings, witness_check,
};

use crate::cli::CliError;

/// 填入 `report.witness`：state witness（含 rowid_gap、觸發器集合）∪ 扣除沖銷後的 mutation 殘差
/// ∪ worktree 摘要不符，依 Debug 字串排序去重；空＝全部 `Consistent`。回傳已沖銷區的文字列。
pub(super) fn populate(
    connection: &Connection,
    report: &mut CohortReportView,
) -> Result<Vec<String>, CliError> {
    let mut verdicts = witness_check(connection).map_err(|_| CliError::Store)?;
    verdicts.extend(mutation_audit_findings(connection).map_err(|_| CliError::Store)?);
    let digests = load_worktree_digests(connection, None).map_err(|_| CliError::Store)?;
    verdicts.extend(worktree_digest_verdict(&digests));
    verdicts.retain(|verdict| *verdict != WitnessVerdict::Consistent);
    verdicts.sort_by_cached_key(|verdict| format!("{verdict:?}"));
    verdicts.dedup();
    report.witness = verdicts;
    retracted_lines(connection)
}

/// 已沖銷區：原介入列與沖銷旁表都保留，報表只是另列出來（F-WIT7、F-MUT6）。
fn retracted_lines(connection: &Connection) -> Result<Vec<String>, CliError> {
    let mut lines = Vec::new();
    for record in load_intervention_retractions(connection).map_err(|_| CliError::Store)? {
        lines.push(format!(
            "已沖銷：介入 {}（簽註 {}）：{}",
            record.intervention,
            record.signoff,
            record.reason.as_str()
        ));
    }
    for record in load_mutation_audit_retractions(connection).map_err(|_| CliError::Store)? {
        lines.push(format!(
            "已沖銷：變更稽核 {}#{}（至 audit {}，簽註 {}，介入 {}）",
            record.table,
            record.row_id,
            record.through_audit_id,
            record.signoff,
            record.intervention
        ));
    }
    Ok(lines)
}
