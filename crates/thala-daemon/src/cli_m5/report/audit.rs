//! §7.2 (d)(s)、§7.5：報表的 witness 欄與已沖銷區；只讀既有 store 查詢，不寫任何列。

use std::io::BufRead;

use rusqlite::Connection;
use thala_domain::intervention::{worktree_digest_verdict, OperatorActionRecord, WitnessVerdict};
use thala_domain::measurement::CohortReportView;
use thala_store::facts::{
    load_intervention_retractions, load_mutation_audit_retractions, load_worktree_digests,
    mutation_audit_findings, witness_check,
};

use crate::cli::CliError;
use crate::cli_m5::ops::{read_ops_actions, OpsLoadError};

/// 解析 host 交付的 ops.jsonl；未啟用、空輸入或任何解析錯誤皆 fail-closed。
#[allow(dead_code)] // 正式接線由 WP6-19 後續子任務交付。
fn parse_ops_input(
    enabled: bool,
    reader: impl BufRead,
) -> Result<Vec<OperatorActionRecord>, OpsLoadError> {
    if !enabled {
        return Err(OpsLoadError::Missing);
    }

    let actions = read_ops_actions(reader)?;
    if actions.is_empty() {
        return Err(OpsLoadError::Missing);
    }
    Ok(actions)
}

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

#[cfg(test)]
mod tests {
    use std::io::{self, BufRead, Cursor};

    use super::*;
    use crate::cli_m5::ops::OpsLoadError;

    const FIRST_HASH: &str = "e29f683f4b9e667bb2e503611408c72bae37de42621e53886614bebab4b254bb";
    const SECOND_HASH: &str = "3414220e5c2c23b9a94bcebaf6fd0135937d079163a3e919fa507d0865f5c91d";

    fn valid_actions() -> String {
        let first = serde_json::json!({
            "op_id": "1700000000000-1",
            "at_unix_ms": 1700000000000_u64,
            "command": "exec submit",
            "flag_names": [],
            "mutating": true,
            "claim": null,
            "declared_purpose": null,
            "prev_hash": "0".repeat(64),
            "hash": FIRST_HASH,
        });
        let second = serde_json::json!({
            "op_id": "1700000000000-2",
            "at_unix_ms": 1700000001000_u64,
            "command": "exec decide",
            "flag_names": [],
            "mutating": true,
            "claim": null,
            "declared_purpose": null,
            "prev_hash": FIRST_HASH,
            "hash": SECOND_HASH,
        });
        format!("{first}\n{second}\n")
    }

    struct UnreadableReader;

    impl io::Read for UnreadableReader {
        fn read(&mut self, _buf: &mut [u8]) -> io::Result<usize> {
            panic!("disabled ops stdin must not read")
        }
    }

    impl BufRead for UnreadableReader {
        fn fill_buf(&mut self) -> io::Result<&[u8]> {
            panic!("disabled ops stdin must not inspect input")
        }

        fn consume(&mut self, _amount: usize) {}
    }

    struct IoFailureReader;

    impl io::Read for IoFailureReader {
        fn read(&mut self, _buf: &mut [u8]) -> io::Result<usize> {
            Err(io::Error::other("fixture read failure"))
        }
    }

    impl BufRead for IoFailureReader {
        fn fill_buf(&mut self) -> io::Result<&[u8]> {
            Err(io::Error::other("fixture read failure"))
        }

        fn consume(&mut self, _amount: usize) {}
    }

    #[test]
    fn m5_aud9_ops_input_missing_empty_malformed_and_chain_fail_closed() {
        assert!(matches!(
            parse_ops_input(false, UnreadableReader),
            Err(OpsLoadError::Missing)
        ));
        assert!(matches!(
            parse_ops_input(true, Cursor::new(Vec::<u8>::new())),
            Err(OpsLoadError::Missing)
        ));
        assert!(matches!(
            parse_ops_input(true, Cursor::new(b"not-json\n")),
            Err(OpsLoadError::Malformed)
        ));
        assert!(matches!(
            parse_ops_input(true, IoFailureReader),
            Err(OpsLoadError::Unreadable)
        ));

        let changed_content = valid_actions().replacen("exec submit", "exec changed", 1);
        assert!(matches!(
            parse_ops_input(true, Cursor::new(changed_content)),
            Err(OpsLoadError::ChainBroken { at_op_id }) if at_op_id == "1700000000000-1"
        ));

        let non_genesis = valid_actions()
            .lines()
            .nth(1)
            .expect("second fixture action")
            .to_owned();
        assert!(matches!(
            parse_ops_input(true, Cursor::new(non_genesis)),
            Err(OpsLoadError::ChainBroken { at_op_id }) if at_op_id == "1700000000000-2"
        ));

        let broken_adjacent = valid_actions().replacen(
            &format!("\"prev_hash\":\"{FIRST_HASH}\""),
            &format!("\"prev_hash\":\"{}\"", "2".repeat(64)),
            1,
        );
        assert!(matches!(
            parse_ops_input(true, Cursor::new(broken_adjacent)),
            Err(OpsLoadError::ChainBroken { at_op_id }) if at_op_id == "1700000000000-2"
        ));

        let valid = parse_ops_input(true, Cursor::new(valid_actions())).unwrap();
        assert_eq!(valid.len(), 2);
        assert_eq!(valid[0].hash, FIRST_HASH);
        assert_eq!(valid[1].hash, SECOND_HASH);
    }
}
