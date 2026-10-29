//! §7.5 第二列、§8.5：merge bypass 稽核（F-BYP1～F-BYP4、F-BYP6）。
//!
//! 把受管 repo 的 origin `refs/heads/<trial_branch>` fetch 到暫存 ref `refs/thala/audit/<seq>`，取
//! `base_commit` 之後的 first-parent 鏈，逐 commit 比對全部 `merge_intents` 的結果 commit。證據分支
//! 的 commit 不是任何 merge 結果，出現在鏈上即 `Bypassed`。git 走 thala-git 的隔離指令（空的全域
//! 設定、不提示認證），report 不讀 forge token；不推送、不改遠端、不 gc。

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rusqlite::Connection;
use thala_domain::ids::ClaimId;
use thala_domain::measurement::{
    merge_bypass_verdict, MeasurementFreezeRecord, MergeBypassVerdict,
};
use thala_git::cli::GitCli;
use thala_store::facts;

use crate::cli::CliError;

/// 單一 git 子程序的期限；逾時即讀不到 target。
const GIT_TIMEOUT: Duration = Duration::from_secs(120);

/// `--target-ref` 只接受凍結的 `trial_branch`（§4.14、I-TGT）；未給或不符都在任何寫入前拒絕。
pub(super) fn check_target_ref(
    target_ref: Option<&str>,
    freeze: &MeasurementFreezeRecord,
) -> Result<(), CliError> {
    match target_ref {
        None => Err(CliError::Input("--bypass-audit 必須搭配 --target-ref")),
        Some(target_ref) if target_ref == freeze.trial_branch => Ok(()),
        Some(_) => Err(CliError::Rejected(
            "REFUSED：--target-ref 只接受凍結的 trial_branch",
        )),
    }
}

/// fetch → first-parent 鏈（由舊到新）→ 刪除暫存 ref。fetch 失敗、ref 不存在或鏈讀不到 → None。
/// 暫存 ref 不論成敗都刪；刪除失敗只輸出錯誤，不改變鏈的結果（殘留由 exit-gate 的 ref 分類計入）。
pub(super) fn first_parent_chain(
    repo_dir: &Path,
    connection: &Connection,
    freeze: &MeasurementFreezeRecord,
) -> Result<Option<Vec<String>>, CliError> {
    let audit_ref = audit_ref(connection, freeze)?;
    let Ok(git) = GitCli::open(repo_dir) else {
        return Ok(None);
    };
    let chain = fetch_and_walk(&git, freeze, &audit_ref);
    let deleted = git.run_with_timeout_env(
        [
            OsString::from("update-ref"),
            OsString::from("-d"),
            OsString::from(&audit_ref),
        ],
        GIT_TIMEOUT,
        &[],
        true,
    );
    if let Err(error) = deleted {
        eprintln!("bypass audit 暫存 ref {audit_ref} 刪除失敗：{error}");
    }
    Ok(chain)
}

/// report 只開唯讀連線、不配置序號：以凍結安裝序號＋現在 unix 組成確定性的暫存 ref 名。
fn audit_ref(
    connection: &Connection,
    freeze: &MeasurementFreezeRecord,
) -> Result<String, CliError> {
    let installed_seq = facts::load_measurement_freezes(connection)
        .map_err(|_| CliError::Store)?
        .into_iter()
        .find(|(record, _, _, _)| record.freeze_digest == freeze.freeze_digest)
        .map(|(_, _, seq, _)| seq)
        .ok_or(CliError::Store)?;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| CliError::Store)?
        .as_secs();
    Ok(format!("refs/thala/audit/{}-{now}", installed_seq.0))
}

fn fetch_and_walk(
    git: &GitCli,
    freeze: &MeasurementFreezeRecord,
    audit_ref: &str,
) -> Option<Vec<String>> {
    // `--refmap=` 只寫命令列的目的 ref，不順手更新 refs/remotes/origin/*。
    let fetched = git
        .run_with_timeout_env(
            [
                "fetch",
                "--no-tags",
                "--no-prune",
                "--no-recurse-submodules",
                "--no-write-fetch-head",
                "--no-auto-maintenance",
                "--refmap=",
                "origin",
                &format!("refs/heads/{}:{audit_ref}", freeze.trial_branch),
            ],
            GIT_TIMEOUT,
            &[],
            false,
        )
        .ok()?;
    if !fetched.status.success() {
        return None;
    }
    let tip = git.resolve_ref(audit_ref).ok()??;
    let walked = git
        .run_with_timeout_env(
            [
                "rev-list",
                "--first-parent",
                "--reverse",
                "--end-of-options",
                &format!("{}..{tip}", freeze.base_commit),
            ],
            GIT_TIMEOUT,
            &[],
            false,
        )
        .ok()?;
    if !walked.status.success() {
        return None;
    }
    let text = String::from_utf8(walked.stdout).ok()?;
    Some(text.lines().map(str::to_owned).collect())
}

/// 全部 `merge_intents` 的結果 commit：根 claim（含作廢凍結）與其子 claim 的 git 操作逐筆讀 intent。
/// 沒有 spawn 列的子 claim 不在其中，它的 merge 會被判為非 Thala（fail-closed）。
pub(super) fn verdict(
    connection: &Connection,
    chain: Option<&[String]>,
) -> Result<MergeBypassVerdict, CliError> {
    let mut claims: Vec<ClaimId> = Vec::new();
    for root in facts::load_root_claim_submission_seqs(connection)
        .map_err(|_| CliError::Store)?
        .into_keys()
    {
        let spawns = facts::load_child_spawns(connection, &root).map_err(|_| CliError::Store)?;
        claims.extend(spawns.into_iter().map(|spawn| spawn.child));
        claims.push(root);
    }
    let mut results = BTreeSet::new();
    for claim in &claims {
        for operation in
            facts::load_git_operations(connection, claim).map_err(|_| CliError::Store)?
        {
            if let Some(intent) =
                facts::load_merge_intent(connection, &operation.id).map_err(|_| CliError::Store)?
            {
                results.insert(intent.planned_commit.to_string());
            }
        }
    }
    Ok(merge_bypass_verdict(chain, &results))
}

/// 文字報表的 bypass 列；非 Clean 即 X3 未交付。
pub(super) fn text_line(verdict: &MergeBypassVerdict) -> String {
    match verdict {
        MergeBypassVerdict::Clean { checked_commits } => {
            format!("X3 bypass audit：Clean（檢查 {checked_commits} 個 commit）")
        }
        MergeBypassVerdict::Bypassed { foreign_commits } => format!(
            "X3 bypass audit：Bypassed（非 Thala merge 的 commit：{}）（X3 未交付）",
            foreign_commits.join(",")
        ),
        MergeBypassVerdict::TargetUnreadable => {
            "X3 bypass audit：TargetUnreadable（讀不到 trial 分支，不得當 Clean）（X3 未交付）"
                .to_owned()
        }
    }
}

#[cfg(test)]
mod tests {
    use thala_domain::measurement::MergeBypassVerdict;

    use super::text_line;

    #[test]
    fn m5_report_bypass_text_line_marks_non_clean_undelivered() {
        assert!(!text_line(&MergeBypassVerdict::Clean { checked_commits: 2 }).contains("未交付"));
        let bypassed = text_line(&MergeBypassVerdict::Bypassed {
            foreign_commits: vec!["c1".into(), "c2".into()],
        });
        assert!(bypassed.contains("c1,c2") && bypassed.contains("未交付"));
        assert!(text_line(&MergeBypassVerdict::TargetUnreadable).contains("未交付"));
    }
}
