//! §7.5 第二列、§8.5：merge bypass 稽核（F-BYP1～F-BYP4、F-BYP6）。
//!
//! 使用 host 預先 fetch 到受管 repo 的 audit ref（或凍結的本機 trial branch），取 `base_commit`
//! 之後的 first-parent 鏈，逐 commit 比對全部 `merge_intents` 的結果 commit。證據分支的 commit
//! 不是任何 merge 結果，出現在鏈上即 `Bypassed`。report 只用 thala-git 的隔離指令讀本機 ref，
//! 不連網、不讀 forge token、不建立或刪除 ref。

use std::collections::BTreeSet;
use std::path::Path;
use std::time::Duration;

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

/// `--target-ref` 只接受凍結的 `trial_branch` 或 host fetch 的 audit ref。
/// report 本身不讀認證、不連遠端；未給或格式不符都在任何寫入前拒絕。
pub(super) fn check_target_ref(
    target_ref: Option<&str>,
    freeze: &MeasurementFreezeRecord,
) -> Result<(), CliError> {
    match target_ref {
        None => Err(CliError::Input("--bypass-audit 必須搭配 --target-ref")),
        Some(target_ref) if target_ref == freeze.trial_branch || is_audit_ref(target_ref) => Ok(()),
        Some(_) => Err(CliError::Rejected(
            "REFUSED：--target-ref 只接受凍結的 trial_branch 或 refs/thala/audit/<seq>",
        )),
    }
}

fn is_audit_ref(reference: &str) -> bool {
    let Some(sequence) = reference.strip_prefix("refs/thala/audit/") else {
        return false;
    };
    !sequence.is_empty()
        && sequence.bytes().all(|byte| byte.is_ascii_digit())
        && sequence.parse::<u64>().is_ok_and(|sequence| sequence > 0)
}

/// 對 host 預先放入受管 repo 的本機 ref 讀 first-parent 鏈（由舊到新）。
/// 不存在、無法解析或走訪失敗一律回 None；report 不 fetch、不建立或刪除 ref。
pub(super) fn first_parent_chain(
    repo_dir: &Path,
    freeze: &MeasurementFreezeRecord,
    target_ref: &str,
) -> Result<Option<Vec<String>>, CliError> {
    let Ok(git) = GitCli::open(repo_dir) else {
        return Ok(None);
    };
    let local_ref = if target_ref == freeze.trial_branch {
        format!("refs/heads/{target_ref}")
    } else {
        target_ref.to_owned()
    };
    Ok(walk_local_ref(&git, freeze, &local_ref))
}

fn walk_local_ref(
    git: &GitCli,
    freeze: &MeasurementFreezeRecord,
    target_ref: &str,
) -> Option<Vec<String>> {
    let tip = git.resolve_ref(target_ref).ok()??;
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

    use super::{is_audit_ref, text_line};

    #[test]
    fn m5_report_bypass_accepts_only_sequence_audit_refs() {
        assert!(is_audit_ref("refs/thala/audit/1"));
        assert!(is_audit_ref("refs/thala/audit/999"));
        assert!(!is_audit_ref("refs/thala/audit/0"));
        assert!(!is_audit_ref("refs/thala/audit/1/extra"));
        assert!(!is_audit_ref("refs/thala/audit/not-a-sequence"));
    }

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
